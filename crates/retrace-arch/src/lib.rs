// M50 (spec §3c): the wall types and the lines a user sees, and the SDK's syscall names.
mod sysnames;
pub use sysnames::syscall_name;
mod wall;
pub use wall::*;
pub mod host;
pub use host::{host_os, HostOs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ec { Svc, Hvc, SysReg, SoftStep, Breakpoint, Watchpoint, DataAbort, InstrAbort, Other(u8) }

pub const SYS_WRITE: u64 = 4;
/// `gettimeofday(struct timeval *tp, struct timezone *tzp, uint64_t *mach_absolute_time)` — the
/// third, xnu-private out-pointer is what `mach_get_times` passes (xnu
/// `libsyscall/wrappers/mach_get_times.c`). The recorder rewrites what the kernel writes there to
/// the guest's own clock (M46 R7).
pub const SYS_GETTIMEOFDAY: u64 = 116;
/// `SYS_write_nocancel` (`sys/syscall.h:437`). Identical `(fd, buf, nbyte)` ABI to `write`; the
/// `_nocancel` variants only skip the pthread cancellation point. libc's **stdio** flush takes this
/// path, so any guest that uses `printf`/`fwrite` — `jq` among them — reaches the console through
/// 397 and never through 4. See `is_write_syscall` and `Box_::is_console_write`.
pub const SYS_WRITE_NOCANCEL: u64 = 397;
pub const SYS_EXIT: u64 = 1;
pub const SVC_IMM: u64 = 0x80;

/// Is this syscall a `write` — the number half of "is the guest writing to the console"?
///
/// Console writes are mirrored into the trace and faked — never forwarded — so the guest's output
/// belongs to the recording rather than to retrace's own stdout, and replay can reproduce it
/// without executing anything. Record and replay MUST agree on what counts (symmetry rule 1), so
/// they share this one predicate instead of each spelling out the condition: an arm that forgets a
/// variant does not diverge loudly, it silently forwards the write to the HOST — which still prints,
/// so a recording looks correct on a terminal while the trace holds no console bytes at all and
/// replay prints nothing. That is exactly how 397 stayed invisible until `jq` (M9).
///
/// M37: the fd half of the test moved into the box (`Box_::is_console_write`), because after
/// `dup2` the console is a slot kind, not a number.
pub fn is_write_syscall(num: u64) -> bool {
    num == SYS_WRITE || num == SYS_WRITE_NOCANCEL
}

/// `SYS_close_nocancel` (`sys/syscall.h:439`).
pub const SYS_CLOSE_NOCANCEL: u64 = 399;

/// Is this syscall a `close` — the number half of "is the guest closing a standard fd"?
///
/// The guest's fd 0/1/2 ARE retrace's own — retrace never virtualized them, it just mirrors writes
/// to them. So forwarding this close hands the guest a live handle on RETRACE's descriptors and it
/// closes them for real: measured with `jq`, which closes fd 1 as it exits, after which every byte
/// retrace itself tried to print — including the mirrored recording — went nowhere, silently and
/// with a 0 exit status. Faked instead (see the record arm). fd > 2 is an ordinary file and still
/// forwards.
///
/// M37: the fd half of the test moved into the box (`Box_::is_console_close`), because after
/// `dup2` the console is a slot kind, not a number.
pub fn is_close_syscall(num: u64) -> bool {
    num == SYS_CLOSE || num == SYS_CLOSE_NOCANCEL
}

pub const SYS_READ: u64 = 3;
pub const SYS_PREAD: u64 = 153;
/// `pread_nocancel`. Header-derived (`sys/syscall.h`: `#define SYS_pread_nocancel 414`).
pub const SYS_PREAD_NOCANCEL: u64 = 414;
pub const SYS_OPEN: u64 = 5;
pub const SYS_CLOSE: u64 = 6;
pub const SYS_MUNMAP: u64 = 73;
pub const SYS_MPROTECT: u64 = 74;
pub const SYS_FSTAT: u64 = 189;
pub const SYS_MMAP: u64 = 197;
pub const SYS_LSEEK: u64 = 199;
pub const SYS_SHARED_REGION_CHECK_NP: u64 = 294;
pub const SYS_SHARED_REGION_MAP_AND_SLIDE_2_NP: u64 = 536;

// M10: the rest of the fd surface, measured from a real `jq '.name' file.json` run (352 traps) and
// resolved against the MacOSX SDK's `sys/syscall.h`. See `fd_operands`.
pub const SYS_DUP: u64 = 41;
pub const SYS_IOCTL: u64 = 54;
pub const SYS_DUP2: u64 = 90;
pub const SYS_FCNTL: u64 = 92;
pub const SYS_SOCKET: u64 = 97;
/// `socketpair(int domain, int type, int protocol, int sv[2])` (M55).
pub const SYS_SOCKETPAIR: u64 = 135;
pub const SYS_CONNECT: u64 = 98;
/// M44: `connect`'s `_nocancel` twin (SDK `SYS_connect_nocancel 409`). No corpus guest reaches it;
/// the twin rule tables it (`tests/nocancel.rs`).
pub const SYS_CONNECT_NOCANCEL: u64 = 409;
pub const SYS_SENDTO: u64 = 133;
/// M65: the TCP socket calls (SDK `sys/syscall.h`). Each has a row in `arg_kinds`.
pub const SYS_ACCEPT: u64 = 30;
pub const SYS_GETPEERNAME: u64 = 31;
pub const SYS_GETSOCKNAME: u64 = 32;
pub const SYS_BIND: u64 = 104;
pub const SYS_LISTEN: u64 = 106;
pub const SYS_GETSOCKOPT: u64 = 118;
pub const SYS_SHUTDOWN: u64 = 134;
pub const SYS_ACCEPT_NOCANCEL: u64 = 404;
pub const SYS_FGETATTRLIST: u64 = 228;
pub const SYS_SHM_OPEN: u64 = 266;
pub const SYS_FSTAT64: u64 = 339;
pub const SYS_READ_NOCANCEL: u64 = 396;
pub const SYS_OPEN_NOCANCEL: u64 = 398;
pub const SYS_FCNTL_NOCANCEL: u64 = 406;
pub const SYS_OPENAT: u64 = 463;
/// M44: `openat`'s `_nocancel` twin (SDK `SYS_openat_nocancel 464`). Reached by `/bin/ed`, and the
/// `xcrun` trio (`desdp`, `dyld_info`, `flex`) when xcrun rebuilds its cache.
pub const SYS_OPENAT_NOCANCEL: u64 = 464;
pub const SYS_FSTATAT64: u64 = 470;
pub const SYS_EXECVE: u64 = 59;
pub const SYS_POSIX_SPAWN: u64 = 244;
/// `fstatfs64(int, struct statfs64 *)` — SDK `sys/mount.h:444`, header-declared like its M10
/// siblings.
pub const SYS_FSTATFS64: u64 = 346;
/// M44: `statfs64(const char *path, struct statfs64 *buf)` — `fstatfs64`'s path twin (SDK 345/346).
/// Reached by `/usr/bin/dddiagnose` since M38.
pub const SYS_STATFS64: u64 = 345;
/// M44: `getattrlistbulk(int dirfd, struct attrlist *alist, void *attrBuf, size_t attrBufSize,
/// uint64_t options)` (SDK 461). Reached by `/bin/ls`, which bulk-enumerates a directory with it.
pub const SYS_GETATTRLISTBULK: u64 = 461;
/// `getdirentries64` — **not in the SDK at all** (libc calls it privately from `opendir`/
/// `readdir`, so no `sys/syscall.h`-adjacent header declares its prototype). Its fd-in-`x0`
/// position is therefore MEASURED, not header-derived: M25-cpython Finding 3 captured the trap
/// arguments `[fd=0x4, buf, 0x2000, &basep]` from CPython's stdlib-directory listing.
pub const SYS_GETDIRENTRIES64: u64 = 344;
/// `recvfrom(int s, void *buf, size_t len, int flags, struct sockaddr *from, socklen_t *fromlen)`.
/// SDK `sys/syscall.h`. Its `x0` is a socket fd, so it belongs in `fd_operands` too — it was in
/// neither table before M29, while its `sendto` counterpart was already in `fd_operands`.
pub const SYS_RECVFROM: u64 = 29;
/// The `_nocancel` spelling of `recvfrom`. Every `_nocancel` variant this repo has met so far was
/// missing from a table its plain sibling was in (M9's console bug, M10's `read_nocancel`, M27's
/// `pread_nocancel`); adding both together is the only way that trap stops repeating.
pub const SYS_RECVFROM_NOCANCEL: u64 = 403;
/// `sysctlbyname(const char *name, void *oldp, size_t *oldlenp, void *newp, size_t newlen)`.
pub const SYS_SYSCTLBYNAME: u64 = 274;
/// `getfsstat64(struct statfs64 *buf, int bufsize, int flags)`. `bufsize` is in BYTES.
pub const SYS_GETFSSTAT64: u64 = 347;

/// `map_with_linking_np` — dyld's overmap-with-linking call. **Its fd is not in a register**: x0 is a
/// guest pointer to `struct mwl_region[]` (x1 = count) and the descriptor is the struct's first
/// field. `fd_operands` cannot express that; see `MWL_REGION_STRIDE` and the box's translation.
pub const SYS_MAP_WITH_LINKING_NP: u64 = 550;

/// `sizeof(struct mwl_region)` (`mach/dyld_pager.h`): `int mwlr_fd` + `vm_prot_t` + `uint64_t` +
/// `mach_vm_address_t` + `mach_vm_size_t` = 4+4+8+8+8. `mwlr_fd` is at offset 0.
pub const MWL_REGION_STRIDE: usize = 32;
/// `MWL_MAX_REGION_COUNT` (`mach/dyld_pager.h`) — data, const, data auth, auth const, objc const.
/// A bound on how much guest memory translation will ever copy for one call.
pub const MWL_MAX_REGION_COUNT: u64 = 5;

/// `AT_FDCWD` — `openat`/`fstatat64`'s "relative to cwd" sentinel. Negative, and NOT a descriptor:
/// translation must pass it through untouched rather than rejecting it as `EBADF`. The ABI
/// delivers it as `0xffff_fffe` in `x0`; `translate_fds` tests the low 32 bits (M38).
pub const AT_FDCWD: i64 = -2;

/// `ioctl` request-code decode, `sys/ioccom.h:74-85`: the parameter length lives in bits 16..29
/// of the request (`IOCPARM_LEN`), capped by `IOCPARM_MASK` (0x1fff, 8191) — the cited bound on
/// `ioctl`'s DIRECT parameter (see its `arg_kinds` row); `IOC_IN`/`IOC_OUT` say which way the
/// kernel copies it.
pub const IOCPARM_MASK: u64 = 0x1fff;
pub const IOC_OUT: u64 = 0x4000_0000;
pub const IOC_IN: u64 = 0x8000_0000;
/// `IOCPARM_LEN(x)`: `((x) >> 16) & IOCPARM_MASK`.
pub fn iocparm_len(request: u64) -> u64 { (request >> 16) & IOCPARM_MASK }

/// Where a destination buffer's byte length lives for a given syscall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestLen {
    /// The length is the value of register `x{n}`.
    Reg(usize),
    /// The length is a `u64` in GUEST MEMORY at the address in `x{n}` — `sysctl`'s `*oldlenp`.
    DerefU64(usize),
}

/// What the kernel does with ONE register argument of a syscall.
///
/// M33's unification. Five functions used to answer "what does this syscall do with each of its
/// arguments" in five incompatible shapes — `fd_operands` and `dest_buffer` keyed by argument
/// index, `reads_guest_buffer` and `writes_via_nested_pointer` by whole syscall (so they lost the
/// index), `allocates_fd` by return value — and nothing could check one against another. M30
/// tabled `pwrite`, `writev`, `sendmsg` and `sendfile` as readers from their prototypes while
/// `fd_operands` still said each "takes no fd". They are VIEWS over this table now
/// (`Shape::fd_operands` etc.), and `tests/legacy_equivalence.rs` proves each still answers what
/// it answered at `e13eb17`, entry for entry, except where its `EXPECTED_DIFFS` says why.
///
/// **Load-bearing kinds:** `Fd`, `Source`, `NestedSource`, `Dest`, `NestedDest` and `Ret::Fd`
/// each change what the box does. **`Scalar` is load-bearing since M37**: `forward_and_diff`
/// forwards it verbatim and never probes it (M34 §4b). `Ptr`/`Path` are the probed DEFAULT (what
/// a position past the row's arity gets), so against `Scalar` the choice is load-bearing —
/// madvise's x0 is the measured instance (`Ptr` → 44 of 44 succeed, `Scalar` → 0) — and against
/// no marking it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgKind {
    /// Not a memory reference: a count, a flag word, an offset, a signal number, a port name.
    ///
    /// Load-bearing since M37: `forward_and_diff` forwards a `Scalar` position verbatim and never
    /// probes it with `host_span` (M34 §4b — a number that happened to equal a mapped guest IPA,
    /// the recorder's own pid, used to reach the host kernel rewritten to a host pointer). So a
    /// position marked `Scalar` must be provably NOT a pointer: one that is would now hand the
    /// kernel a raw guest IPA, an `EFAULT` where there was none or a read of retrace's own memory.
    Scalar,
    /// A GUEST file descriptor — `translate_fds` rewrites it to the host's before forwarding.
    ///
    /// The M10 analogue of `Box_::is_console_write` (the ONE shared console predicate): one shared
    /// table rather than a condition spelled out at each call site, because a forgotten `Fd` does
    /// not diverge loudly — it forwards a raw guest fd to the host kernel, which then acts on
    /// RETRACE's descriptor of that number. A position that is not `Fd` is simply not translated,
    /// so a non-`Fd` position must mean
    /// "provably not a descriptor", never "not gotten to yet". (Before M33 the same silence
    /// covered a whole syscall absent from the table; an absent ROW is loud now — `forwarded_shape`
    /// panics on it at the forward point — and only the per-position silence remains.)
    ///
    /// `dirfd` positions (`openat`, `fstatat64`) are `Fd` too; `AT_FDCWD` is negative *in its low
    /// 32 bits* and passes through translation untouched.
    Fd,
    /// A NUL-terminated path. **Why every path-taking call is absent from the readers**, since
    /// they plainly read guest memory: the kernel stops at `PATH_MAX` (1024), which sits far
    /// inside the 64 KiB production window, so no band can be in reach. That bound is the
    /// argument — not "paths are short" — and it is why a test that shrinks `window_cap` below
    /// `PATH_MAX` can make the kernel read a canary as path bytes while production cannot.
    Path,
    /// The kernel READS a caller-sized buffer through it, and no kernel-side cap below the window
    /// can be cited. (M30's membership rule — in full below.)
    ///
    /// The M30 guard-band canary is written into guest memory just past each argument's diff
    /// window and restored before the vCPU resumes, so no *guest* can observe it. The kernel can.
    /// When a syscall READS more than its diff window through a pointer, it consumes those canary
    /// bytes as data: the guest's externally visible output is silently wrong on record, while
    /// record and replay stay bit-identical (the bytes are restored, so nothing diverges) — the
    /// one failure class a determinism oracle cannot see. `forward_and_diff` therefore skips the
    /// fill entirely for a call with any `Source` or `NestedSource` argument, falling back to
    /// M27's original before/after band comparison.
    ///
    /// **REPRODUCED** at M30 Task 4 fix round 1: a guest writing a 128 KiB buffer of `'A'`
    /// produced 64 corrupt bytes at offset `0x10080`, matching `canary_byte` exactly. The
    /// corrupting entry was a **stale register** holding `buf + 128`, whose own band therefore
    /// landed 64 KiB downstream — inside the region the kernel read. So the trigger is not "an
    /// input buffer bigger than the window": ANY register pointing into a large buffer plants a
    /// canary 64 KiB past itself, and the band shrink cannot help (that same stale window had
    /// shrunk the real buffer's band to zero). That is why the exclusion is per CALL, not per
    /// declared argument: `reads_guest_buffer` answers for the whole syscall and the caller must
    /// skip all eight registers, not just the arguments the call actually declares.
    ///
    /// **Membership rule**: the call's documented contract has the kernel read a caller-supplied
    /// buffer whose length the CALLER chooses, and which no `Dest` entry widens the window to
    /// cover. That is checkable against the man page and `sys/syscall.h`, not guessed. A bound
    /// that cannot be cited is not a bound — then the argument is `Source`, not `Ptr`.
    ///
    /// **Deliberately asymmetric.** Under-including corrupts the guest's output silently, so
    /// where the two errors compete, listing wins. Every `_nocancel` spelling shares its plain
    /// form's row: that pairing is the trap M9, M10 and M27 each hit separately. Whatever is
    /// listed still gets M27's before/after band comparison, which `forward_and_diff` runs
    /// unchanged on an unfilled band, so nothing here is left weaker than it was before M30.
    ///
    /// **But over-including is NOT free.** The claim that a listed call "has no destination
    /// buffer worth canarying" holds for `write`, `writev`, `sendto` and `msync`. It is FALSE for
    /// `sendfile` (337) and `mach_msg2_trap` (-47) — each row says why — so for those two the
    /// exclusion costs real destination-side canary coverage. They stay listed anyway: both
    /// genuinely read guest memory, dropping either risks the reproduced Critical, and a decision
    /// keyed on `num` alone has no way to say "fill past argument 3 but not argument 4".
    /// Recovering that coverage needed a per-ARGUMENT direction notion the old predicate could not
    /// express; this table IS that notion, but the stale-register reproduction above is why the
    /// fill decision still cannot use it per argument — recovering the coverage stays owed.
    ///
    /// **The residual gap, stated plainly**: an unlisted syscall that reads past its window still
    /// corrupts, in exactly the way the reproduction did and with exactly as little noise. The
    /// rows are the contract-derived family of guest→kernel transfers, not a proof of
    /// exhaustiveness; `ioctl`'s nested pointers are the clearest admitted hole (see its row).
    Source,
    /// The kernel reads through pointers INSIDE the pointed-to struct (`iovec.iov_base`,
    /// `msghdr.msg_iov`, `sf_hdtr`, `posix_spawn`'s `argv`). The TOTAL across an iovec vector is
    /// unbounded even though the iovec array itself is small. Not translated — a guest IPA reaches
    /// the kernel as a host address, so the read returns wrong bytes or `EFAULT`. A fidelity
    /// hazard, not a wild write; forwarded exactly as before M33, when `writes_via_nested_pointer`
    /// covered the nested shape for the WRITE side only and this side was listed among the readers
    /// as a separate hazard. Counts as a reader for the canary decision.
    NestedSource,
    /// The kernel WRITES through it and the length is where `DestLen` says.
    ///
    /// **The forwarded-count clamp and the diff window must both consult this**, which is why it
    /// is one table rather than a predicate per shape. The clamp decides how many bytes the host
    /// kernel may write into the guest buffer; the window decides how many are looked at
    /// afterwards and captured as `Event::Syscall` writes. A disagreement between them is the M26
    /// defect: the kernel writes past what the diff inspects, the excess lands in guest memory on
    /// record and in no `Event`, and replay restores stale bytes there — invisibly, because
    /// `(num, args)` still match. No row has more than one `Dest`: `dest_buffer` returns ONE and
    /// the clamp/window consult it, so a second would be picked silently — the schema test forbids
    /// it.
    ///
    /// **Seeded only with what is measured or SDK-verified.** M29 added `getdirentries64`,
    /// `recvfrom` (both spellings) and `getfsstat64`/`sysctlbyname` (sysctl's own shape); each of
    /// those rows names its own second destination where it has one, so a later reader can see it
    /// was considered and dismissed on a number rather than overlooked. M34 measured the three
    /// M29 left as "structurally capable of overrunning": `proc_info` and `csops` joined (their
    /// blob/list callnums are bounded only by the caller's length), and `getattrlist`/
    /// `fgetattrlist` did NOT — the kernel caps them at 15,360 bytes before writing, which is the
    /// `Ptr` rule's case, and their rows cite it. After M34 no `Ptr` in this table means "not
    /// measured"; every one names its bound. The corpus maximum across all five, measured
    /// 2026-09-13, is 1,052 bytes: both new rows are inert for the window today and live for the
    /// clamp, which is the half that protects retrace's own process.
    Dest(DestLen),
    /// The kernel writes through pointers INSIDE the pointed-to struct (`iovec.iov_base`,
    /// `msghdr.msg_iov`).
    ///
    /// M27: `forward_and_diff` translates only top-level register arguments, so a guest IPA would
    /// reach the host kernel AS A HOST ADDRESS. That is not a fidelity gap like the truncation
    /// class — it is a potential wild write into retrace's own process. The reading that they
    /// would merely `EFAULT` (guest IPAs being unlikely to be mapped in retrace's process) is an
    /// INFERENCE, and the downside of it being wrong is severe. So they are refused by value in
    /// retrace-core rather than tested or translated, the way `guest_workq_kernreturn` refuses an
    /// unenumerated opcode — never forwarded. Translating them properly needs the
    /// `translate_mwl_regions` treatment plus its own measurement of the struct layout.
    ///
    /// The iovec and msghdr rows are the MEASURED family, not a proof of exhaustiveness — all
    /// header-derived from `sys/syscall.h`. `aio_read` (216, via `aiocb.aio_buf`) has the same
    /// nested-write shape and no row, because no guest this repo runs is measured to call it
    /// (`forwarded_shape` names it if one does); `sendfile` (337, via `sf_hdtr`'s iovecs) has the
    /// nested shape on the READ side and is `NestedSource` on its row.
    ///
    /// M47 added `__mac_syscall` (381) and its `MAC_SYSCALL_MAGIC` band: a policy may write through
    /// a pointer inside `arg` (AMFI's `outFlags`). Those two are modelled above the generic arm per
    /// `(policy, call)`: the arm refuses an unmodelled pair by value (`mac_syscall_model`), and the
    /// generic arm's `writes_via_nested_pointer` assert is the backstop if the arm is ever removed.
    NestedDest,
    /// A pointer modelled no further than the flat window and the guard band: a read the kernel
    /// itself bounds far inside the window (a `sockaddr`, an `ioctl` parameter), a fixed struct it
    /// writes (`struct stat`), or an in/out scalar. **The row comment names the bound and its
    /// citation.** A bound that cannot be cited is not a bound — then the argument is `Source`.
    Ptr,
}

/// What the return value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ret {
    Plain,
    /// A NEW guest descriptor, bound to a fresh guest slot by `bind_returned_fd`. `socket` and
    /// `shm_open` are here for the same reason `open` is: guest fds are not files-only.
    ///
    /// **`dup2` is deliberately `Plain`.** It names its own target descriptor instead of taking
    /// the lowest free one, so binding its return like the others would put the new mapping in the
    /// wrong slot. Until M37 no guest in the gate called it (measured: zero in the `jq` run) and
    /// retrace-core asserted on it rather than modelling it wrong — a silently mis-modelled `dup2`
    /// aliases the wrong file. M37 models it: `Box_::guest_dup2` writes the guest's own target slot
    /// and returns it, so the return is a slot the guest named, not a fresh allocation.
    Fd,
    /// Two new descriptors, in x0 and x1 — `pipe` (bsd/kern/sys_pipe.c, `retval[0]`/`retval[1]`).
    /// `allocates_fd` is false for it (that view means "bind ONE return via `bind_returned_fd`");
    /// `returns_fd_pair` is the view the pair path consults. M38 modelled it: `host_svc` returns
    /// `x1`, `bind_returned_pair` allocates the read end first (xnu's order), and `set_ret1` writes
    /// `x1` on both sides. Before M38 the guest received retrace's host read-end unbound in `x0`
    /// and its own stale `x1` — `/bin/csh`/`/bin/tcsh` used both ends one landmark before their
    /// `fork` wall and got EBADF twice (M37 evidence, audit 3).
    FdPair,
    /// Two new descriptors written through the pointer argument at this index, as `int[2]` in guest
    /// memory, with `x0` 0 — `socketpair` (bsd/kern/uipc_syscalls.c `socketpair`, `copyout` of `sv`; M55).
    /// `allocates_fd` and `returns_fd_pair` are false for it. The forward writes two HOST descriptors
    /// through the pointer; `forward_and_diff` binds both to guest slots (`bind_returned_pair`, `sv[0]`
    /// first), rewrites the 8 bytes with the guest numbers and records that rewrite as the call's write,
    /// so replay applies it and compares its own two `alloc()`s with it. `returns_fd_pair_out` is the view.
    FdPairOut(usize),
}

/// One syscall's argument kinds, in register order, plus its return kind.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub args: &'static [ArgKind],
    pub ret: Ret,
}

impl Shape {
    /// Which operand indices hold a GUEST descriptor (view: the old `fd_operands`).
    pub fn fd_operands(&self) -> impl Iterator<Item = usize> + '_ {
        self.args.iter().enumerate().filter(|(_, k)| **k == ArgKind::Fd).map(|(i, _)| i)
    }
    /// The destination buffer as `(argument index, where its length lives)` (view: `dest_buffer`).
    pub fn dest_buffer(&self) -> Option<(usize, DestLen)> {
        self.args.iter().enumerate().find_map(|(i, k)| match k {
            ArgKind::Dest(len) => Some((i, *len)),
            _ => None,
        })
    }
    /// Does the kernel read guest memory through this call in an amount no window bounds?
    pub fn reads_guest_buffer(&self) -> bool {
        self.args.iter().any(|k| matches!(k, ArgKind::Source | ArgKind::NestedSource))
    }
    /// Does the kernel write through a pointer inside a guest struct? (Refused by value.)
    pub fn writes_via_nested_pointer(&self) -> bool { self.args.contains(&ArgKind::NestedDest) }
    /// Does the return value need binding to a fresh guest fd slot?
    pub fn allocates_fd(&self) -> bool { self.ret == Ret::Fd }
}

/// The table. `None` means UNENUMERATED — no guest in this repo's corpora has been measured to
/// dispatch `num` and no legacy table listed it. `forwarded_shape` turns that into a panic at the
/// forward point; the views below turn it into their empty answer, because they are also consulted
/// on replay for events of syscalls the box emulates above the trace.
///
/// Every row's comment is its C prototype. Rows are written from the prototype and never bent to
/// match a legacy table; `tests/legacy_equivalence.rs` lists each disagreement with its reason.
/// Mach traps are keyed by the two's-complement `u64` the trap carries (`-47` is mach_msg2).
pub fn arg_kinds(num: u64) -> Option<&'static Shape> {
    use ArgKind::*;
    use DestLen::{DerefU64, Reg};
    const P: Ret = Ret::Plain;
    const F: Ret = Ret::Fd;
    macro_rules! row {
        ($ret:expr, [$($k:expr),* $(,)?]) => { Some(&Shape { args: &[$($k),*], ret: $ret }) };
    }
    match num {
        // ---- the read/write families -------------------------------------------------------
        // read(int fd, void *buf, size_t nbyte) / read_nocancel. **`_nocancel` variants share
        // their plain form's row deliberately.** macOS libc routinely takes ONLY the `_nocancel`
        // path — measured in one `jq` run: `read`(3) is called zero times and `read_nocancel`(396)
        // twice; `fcntl_nocancel`(406) appears alongside `fcntl`(92). A plain-only table fails
        // *silently*, which is exactly how M9's console bug survived until `jq`.
        SYS_READ | SYS_READ_NOCANCEL => row!(P, [Fd, Dest(Reg(2)), Scalar]),
        // pread(int fd, void *buf, size_t nbyte, off_t offset) / pread_nocancel. 414 was missing
        // from THREE tables at once before M27 (fd, clamp, window), and the missing clamp was the
        // serious one: an unclamped forward lets the host kernel write past the guest buffer's
        // backing. One row cannot be missing from one view and not another.
        SYS_PREAD | SYS_PREAD_NOCANCEL => row!(P, [Fd, Dest(Reg(2)), Scalar, Scalar]),
        // write(int fd, const void *buf, size_t nbyte) / write_nocancel: x1 is read for x2 bytes,
        // and x2 is the caller's. This is M30's reproduced canary case.
        SYS_WRITE | SYS_WRITE_NOCANCEL => row!(P, [Fd, Source, Scalar]),
        // pwrite(int fd, const void *buf, size_t nbyte, off_t offset) / pwrite_nocancel. M30
        // tabled both as readers; fd_operands never had either (EXPECTED_DIFFS).
        154 | 415 => row!(P, [Fd, Source, Scalar, Scalar]),
        // writev(int fd, const struct iovec *iov, int iovcnt) / writev_nocancel: the kernel reads
        // each iov_base for iov_len — nested, caller-sized, untranslated (M30). 412 is the one
        // untranslated-fd row a corpus guest (/bin/ed) is measured to dispatch (tests/census.rs).
        121 | 412 => row!(P, [Fd, NestedSource, Scalar]),
        // pwritev(int fd, const struct iovec *iov, int iovcnt, off_t offset) / pwritev_nocancel:
        // M44's twin set found 543 (`sys/syscall.h`) missing this row; joined the same way as
        // every other pair — sharing 541's row means 543 is forwarded exactly as 541 is today.
        541 | 543 => row!(P, [Fd, NestedSource, Scalar, Scalar]),
        // readv(int fd, struct iovec *iov, int iovcnt) / readv_nocancel: the kernel WRITES through
        // iov_base — refused by value in retrace-core before translate_fds ever runs (M27).
        120 | 411 => row!(P, [Fd, NestedDest, Scalar]),
        // preadv(int fd, struct iovec *iov, int iovcnt, off_t offset) / preadv_nocancel: M44's twin
        // set found 542 (`sys/syscall.h`) missing this row; joined the same way. Sharing 540's row
        // means 542 is refused by the generic forward arm's `writes_via_nested_pointer` assert
        // exactly as 540 is.
        540 | 542 => row!(P, [Fd, NestedDest, Scalar, Scalar]),
        // ---- sockets ------------------------------------------------------------------------
        // recvmsg(int s, struct msghdr *msg, int flags) / recvmsg_nocancel: msg_iov is nested.
        27 | 401 => row!(P, [Fd, NestedDest, Scalar]),
        // recvmsg_x(int s, struct msghdr_x *msgp, u_int cnt, int flags): the public SDK carries
        // only the number (`SYS_recvmsg_x 480`, sys/syscall.h); the prototype and `struct
        // msghdr_x` are xnu's private bsd/sys/socket.h (`PRIVATE` block) — the source named the
        // way getdirentries64's measured shape is.
        480 => row!(P, [Fd, NestedDest, Scalar, Scalar]),
        // sendmsg(int s, const struct msghdr *msg, int flags) / sendmsg_nocancel: with sendto, the
        // socket-side spelling of the same two shapes — flat buffer and iovec vector.
        28 | 402 => row!(P, [Fd, NestedSource, Scalar]),
        // sendmsg_x(int s, const struct msghdr_x *msgp, u_int cnt, int flags): prototype from
        // xnu's private bsd/sys/socket.h, as for recvmsg_x — the SDK has only `SYS_sendmsg_x 481`.
        481 => row!(P, [Fd, NestedSource, Scalar, Scalar]),
        // sendto(int s, const void *buf, size_t len, int flags, const struct sockaddr *to,
        //        socklen_t tolen). `to`: the kernel rejects tolen > SOCK_MAXADDRLEN (255,
        // sys/socket.h) — a cited bound, so Ptr. 413 is the _nocancel spelling: it was in
        // reads_guest_buffer and not in fd_operands — the _nocancel trap a fourth time.
        SYS_SENDTO | 413 => row!(P, [Fd, Source, Scalar, Scalar, Ptr, Scalar]),
        // recvfrom(int s, void *buf, size_t len, int flags, struct sockaddr *from,
        //          socklen_t *fromlen): destination x1, length x2 (M29). It also writes `from`
        // (x4) — unmodelled by decision: the kernel caps that write at the real address size
        // (`sockaddr_storage` is 128 bytes), NOT at `*fromlen`, so it is self-bounding and already
        // deep inside the flat window; `*fromlen` (x5) is 4 bytes in-out. Its x0 is a socket fd:
        // it was in neither the fd nor the dest table before M29, while its `sendto` counterpart
        // was already in fd_operands — the M10 class, and the same both-tables-at-once asymmetry
        // M27 found in pread_nocancel.
        SYS_RECVFROM | SYS_RECVFROM_NOCANCEL => row!(P, [Fd, Dest(Reg(2)), Scalar, Scalar, Ptr, Ptr]),
        // connect(int s, const struct sockaddr *name, socklen_t namelen) / connect_nocancel:
        // namelen > SOCK_MAXADDRLEN (255) is rejected — the cited bound. M44: the twin joins.
        SYS_CONNECT | SYS_CONNECT_NOCANCEL => row!(P, [Fd, Ptr, Scalar]),
        // M65: bind(int s, const struct sockaddr *name, socklen_t namelen): the kernel rejects namelen >
        // SOCK_MAXADDRLEN (255, sys/socket.h), the cited bound for the address.
        SYS_BIND => row!(P, [Fd, Ptr, Scalar]),
        // listen(int s, int backlog).
        SYS_LISTEN => row!(P, [Fd, Scalar]),
        // accept(int s, struct sockaddr *addr, socklen_t *addrlen) -> a NEW descriptor. The address is
        // written up to SOCK_MAXADDRLEN (255) and `*addrlen` is 4 bytes in-out.
        SYS_ACCEPT | SYS_ACCEPT_NOCANCEL => row!(F, [Fd, Ptr, Ptr]),
        // getsockname and getpeername(int s, struct sockaddr *name, socklen_t *namelen): the same bound,
        // SOCK_MAXADDRLEN (255), and the 4-byte in-out length.
        SYS_GETSOCKNAME | SYS_GETPEERNAME => row!(P, [Fd, Ptr, Ptr]),
        // getsockopt(int s, int level, int name, void *val, socklen_t *avalsize): `val` is written up to
        // the option's size (an int, a struct linger or a struct timeval: at most 16 bytes), `*avalsize` is 4.
        SYS_GETSOCKOPT => row!(P, [Fd, Scalar, Scalar, Ptr, Ptr]),
        // shutdown(int s, int how).
        SYS_SHUTDOWN => row!(P, [Fd, Scalar]),
        // socket(int domain, int type, int protocol) → a NEW descriptor: guest fds are not
        // files-only.
        SYS_SOCKET => row!(F, [Scalar, Scalar, Scalar]),
        // setsockopt(int s, int level, int name, const void *val, socklen_t valsize): `val` is read
        // for `valsize` bytes, the `write` row's convention (Source: the caller chooses the length).
        // M48 (walls.md §1 row 6): libuv's `uv__stream_open` issues SOL_SOCKET/SO_OOBINLINE on the
        // inherited stdout PIPE — an Apple-only call the host answers ENOTSOCK, which libuv ignores.
        // Forwarded, the descriptor translated like any other.
        SYS_SETSOCKOPT => row!(P, [Fd, Scalar, Scalar, Source, Scalar]),
        // sendfile(int fd, int s, off_t offset, off_t *len, struct sf_hdtr *hdtr, int flags).
        // No guest in this repo issues 337 (M32 §2, by grep) — every kind here is header truth,
        // unexercised. The bulk data comes from a FILE, but `hdtr`'s header and trailer iovecs are
        // guest memory the kernel reads with caller-chosen lengths: the nested read M30 listed.
        // `*len` is in-out, 8 bytes: the kernel writes the transferred byte count back through it
        // — a destination, which is why M30's "no destination worth canarying" claim is FALSE here
        // and the reader listing costs real destination-side canary coverage on this call.
        337 => row!(P, [Fd, Fd, Scalar, Ptr, NestedSource, Scalar]),
        // ---- memory -------------------------------------------------------------------------
        // msync(void *addr, size_t len, int flags) / msync_nocancel: `len` is the caller's and the
        // kernel reads the range to flush it — listed by M30 on that INFERENCE. All guest memory
        // is anonymous (the SPTM rule), which probably makes the read moot — but "probably" is an
        // inference about kernel internals, and the cost of being wrong is a silent corruption
        // while the cost of listing it is nothing.
        65 | 405 => row!(P, [Source, Scalar, Scalar]),
        // mmap(void *addr, size_t len, int prot, int flags, int fd, off_t offset): the fd is x4,
        // consumed by guest_mmap_file, which translates for itself and never reaches
        // forward_and_diff — the exception that makes a single choke point insufficient.
        SYS_MMAP => row!(P, [Scalar, Scalar, Scalar, Scalar, Fd, Scalar]),
        // ---- mach ---------------------------------------------------------------------------
        // mach_msg2_trap(void *msg, u64 options, u64 bits_and_send_size, u64 remote_and_local,
        //   u64 voucher_and_id, u64 desc_count_and_rcv_name, u64 rcv_size_and_priority, u64 timeout)
        // — keyed as the two's-complement of -47, matching how the negative mach traps are
        // compared everywhere else. The kernel reads the message buffer at x0; retrace-core bounds
        // `send_size` to `machmsg::SEND_SIZE_MAX` (4 KiB) by assert, before `route()` even runs.
        //
        // The receive buffer is the SAME pointer and a live destination: `machmsg.rs`'s
        // `FORWARD_ALLOWLIST` sends six ids (five until M48 added 3419) through `forward_and_diff`,
        // and `3405 task_info` and `412 host_get_special_port` are there *precisely because* the
        // kernel writes a reply into guest memory which is then captured as `writes` — a path the
        // corpus exercises on every jq and CPython run, not a hypothetical. So M30's "no
        // destination worth canarying" claim is FALSE here too, and the reader listing costs
        // destination-side coverage on live traffic. It stays `Source`, unwidened, and the reason
        // is now a measurement:
        //
        // **M32 measured the reason this entry used to give, and disproved it.** That reason was:
        // "a band lands wherever some register points, and nothing relates that to the message's
        // own extent." For argument 0 the two ARE related — the band's start is `ipa + window_cap`,
        // `window_cap` is 65536 on every production constructor, and the 4096 ceiling above holds
        // for every mach_msg2 call — so a band on this argument provably cannot land inside the
        // region the kernel reads. The old sentence is left NAMED rather than silently swapped,
        // per CLAUDE.md's own rule: a superseded claim is left standing with a forward pointer
        // rather than quietly corrected, so a reader who met it before can tell it was overturned
        // rather than wonder whether they misremembered it. (An earlier draft of this comment said
        // the sentence is kept "because it is cited by the proof that replaced it" — it is not
        // cited anywhere; that was a wrong supporting fact bolted to a right decision, which is the
        // class M32 spent the milestone catching.)
        //
        // **The entry stays anyway, and the reason is now the measurement, not the hazard.** M32
        // walked 35 real mach_msg2 landmarks across hello_dyn, jq and CPython: 13 were `Route::
        // Forward` (the only route `forward_and_diff`, and so any canary fill, ever runs for), and
        // their maximum `avail` was 24,672 bytes against the 65,536 a band needs to exist at all —
        // zero bands. Removing this entry would therefore change nothing observable today, while
        // requiring a per-ARGUMENT direction notion the old whole-syscall predicate could not
        // express. The residual is depth, not shape: nothing bounds the stack depth at which a
        // governed id can fire, and all 13 measured calls are process-initialisation calls. See
        // `docs/superpowers/specs/2026-09-09-retrace-m32-dirtable-design.md` §9 and M32's section
        // of `docs/status-log.md`.
        0xffff_ffff_ffff_ffd1 => row!(P, [Source, Scalar, Scalar, Scalar, Scalar, Scalar, Scalar, Scalar]),
        // ---- descriptors --------------------------------------------------------------------
        // close(int fd) / close_nocancel
        SYS_CLOSE | SYS_CLOSE_NOCANCEL => row!(P, [Fd]),
        // dup(int fd) → a NEW descriptor
        SYS_DUP => row!(F, [Fd]),
        // dup2(int fd, int fd2): fd2 is the guest's own TARGET slot, never translated (M37 models
        // it in `forward_and_diff::guest_dup2`); the return is the slot, not a fresh allocation
        // (Ret::Plain).
        SYS_DUP2 => row!(P, [Fd, Scalar]),
        // fcntl(int fd, int cmd, ...) / fcntl_nocancel (406 measured beside 92 in the jq run — see
        // the read row). The third argument is cmd-dependent: an int for F_GETFL/F_SETFD/F_DUPFD, a
        // pointer for F_GETPATH (writes ≤ MAXPATHLEN 1024) and F_PREALLOCATE (a 32-byte fstore_t,
        // in-out) — every pointer case far inside the window. M38: the per-command refinement is
        // `shape_of`; `F_DUPFD`/`F_DUPFD_CLOEXEC` are table operations (`guest_fcntl_dupfd`), never
        // forwarded.
        SYS_FCNTL | SYS_FCNTL_NOCANCEL => row!(P, [Fd, Scalar, Ptr]),
        // fstat(int fd, struct stat *buf) / fstat64: a fixed 144-byte struct (sys/stat.h).
        SYS_FSTAT | SYS_FSTAT64 => row!(P, [Fd, Ptr]),
        // fstatfs64(int fd, struct statfs64 *buf) (SDK sys/mount.h:444): a fixed 2168-byte struct
        // (measured at M29 Task 7).
        // M25-cpython Task 3, header-derived like its M10 siblings (see its constant).
        SYS_FSTATFS64 => row!(P, [Fd, Ptr]),
        // lseek(int fd, off_t offset, int whence)
        SYS_LSEEK => row!(P, [Fd, Scalar, Scalar]),
        // ioctl(int fd, unsigned long request, void *arg): the kernel copies IOCPARM_LEN(request)
        // bytes in and/or out, at most IOCPARM_MASK = 0x1fff (sys/ioccom.h:74) — the cited bound
        // on the DIRECT parameter (it is `iocparm_len`'s own mask, so the bound holds by
        // definition), and `ioctl_request_codes_the_corpora_issue_decode_as_the_row_states` pins
        // the decoded length and direction for every request the census measured (2026-09-12,
        // four distinct codes):
        //   0x4004667a FIODTYPE          _IOR('f', 122, int)          len 4, OUT
        //   0x40087468 TIOCGWINSZ        _IOR('t', 104, winsize)      len 8, OUT
        //   0x40487413 TIOCGETA          _IOR('t',  19, termios)      len 72, OUT
        //   0x80086804 DTRACEHIOC_ADDDOF _IOW('h',   4, user_addr_t)  len 8, IN
        // The fourth is the nested case §4b asked about: its 8-byte parameter IS a guest pointer
        // to a `dof_ioctl_data_t`, which the kernel follows (bsd/dev/dtrace/dtrace.c
        // `dtrace_ioctl_helper`, `copyin(user_address + offsetof(dof_ioctl_data_t,
        // dofiod_count), …)`), and dyld issues it on nearly every dynamic guest to register DOF
        // sections. MEASURED (M33 t5, 10 guests: jq, CPython, /bin/ps, ls, date, sh, zsh, sort,
        // sleep, hostname): every one returns `ret=0xe err=true` — EFAULT — because that first
        // nested copyin reads a GUEST address in retrace's process, so the later `copyout` of
        // generation ids into the same struct is unreachable and no guest byte is written. It is
        // a forwarded nested pointer, unrefused, and owed to a successor (the M27 class): the
        // refuse-by-value assert §4b pre-authorised would make every dynamic guest unrecordable,
        // which is the spec's own §9 halt clause (Ruling 4). Ptr on the direct bound; the nested
        // residual is named here, not modelled. M38: `FIOCLEX`/`FIONCLEX` are `Scalar` via
        // `shape_of`.
        SYS_IOCTL => row!(P, [Fd, Scalar, Ptr]),
        // ffsctl(int fd, u_long cmd, caddr_t data, u_int options) (245) (syscalls.master): `ioctl`'s
        // shape, the kernel copies IOCPARM_LEN(cmd) <= IOCPARM_MASK = 0x1fff bytes of `data` in and/or
        // out (sys/ioccom.h), so the same cited bound as `ioctl`'s row: Ptr. MEASURED (copyfile onto an
        // existing file, `fs::copy`'s fallback): cmd 0xc00c4114, IOC_INOUT, len 12, group 'A'. Only that
        // command is admitted (`ffsctl_refusal`, before the forward): an IOC_VOID command's `data` is a
        // value, not a pointer, and nothing here would tell. The measured command's parameter is direct;
        // a command whose parameter nests a pointer is the same residual `ioctl`'s row names, not modelled.
        245 => row!(P, [Fd, Scalar, Ptr, Scalar]),
        // fgetattrlist(int fd, struct attrlist *alist, void *attrbuf, size_t bufsize, u_long opts):
        // alist is a fixed 24-byte struct (sys/attr.h, sizeof). attrbuf is a destination the KERNEL
        // bounds, not the caller: it reaches `getattrlist_internal` → `getvolattrlist` /
        // `vfs_attr_pack_internal`, and each packer rejects with ENOMEM BEFORE any copyout when
        // the packed result exceeds `attr_max_buffer` — ATTR_MAX_BUFFER_LONGPATHS = 8192 − 1024 +
        // 8192 = 15,360 (sys/attr.h; bsd/vfs/vfs_attrlist.c, the `ab.allocated > attr_max_buffer`
        // gates and the copy `lmin(buf_size, ab.allocated)`). The cited bound, four times inside
        // the window, so Ptr by the rule above — M34 Ruling 1, pinned by
        // `truncguard::the_window_widens_for_the_m34_rows_and_not_for_getattrlist`. Corpus
        // maximum measured 2026-09-13: 40 bytes.
        SYS_FGETATTRLIST => row!(P, [Fd, Ptr, Ptr, Scalar, Scalar]),
        // getdirentries64(int fd, char *buf, u_int bufsize, off_t *basep): destination x1, length
        // x2 (M29). It also writes 8 bytes at `*basep` (x3) — unmodelled by decision: 8 bytes sits
        // far inside the flat 64 KiB window every pointer argument already receives, so it cannot
        // produce the truncation class `Dest` exists to prevent. Its fd position is MEASURED, not
        // header-derived: the call is not in the SDK (M25-cpython Task 3, Finding 3 — see its
        // constant).
        SYS_GETDIRENTRIES64 => row!(P, [Fd, Dest(Reg(2)), Scalar, Ptr]),
        // ---- paths --------------------------------------------------------------------------
        // open(const char *path, int flags, mode_t mode) / open_nocancel → a NEW descriptor
        SYS_OPEN | SYS_OPEN_NOCANCEL => row!(F, [Path, Scalar, Scalar]),
        // openat(int dirfd, const char *path, int flags, mode_t mode) / openat_nocancel → a NEW
        // descriptor. The dirfd is translated; AT_FDCWD passes through untouched. M44: 464 was the
        // `_nocancel` trap's fifth instance, and four corpus binaries stopped on it.
        SYS_OPENAT | SYS_OPENAT_NOCANCEL => row!(F, [Fd, Path, Scalar, Scalar]),
        // fstatat64(int dirfd, const char *path, struct stat *buf, int flag): a dirfd like
        // openat's; buf is the fixed 144-byte struct (sys/stat.h).
        SYS_FSTATAT64 => row!(P, [Fd, Path, Ptr, Scalar]),
        // statfs64(const char *path, struct statfs64 *buf): the path twin of fstatfs64 (SDK
        // 345/346); buf is the same fixed 2,168-byte struct, measured at M29 Task 7 for fstatfs64 —
        // the cited bound. M44 (t0 M3: /usr/bin/dddiagnose reaches it).
        SYS_STATFS64 => row!(P, [Path, Ptr]),
        // getattrlistbulk(int dirfd, struct attrlist *alist, void *attrBuf, size_t attrBufSize,
        //                 uint64_t options): alist is the fixed 24-byte struct its getattrlist
        // siblings cite. attrBuf is filled with as many entries as fit in attrBufSize — the
        // CALLER's size, with no kernel cap below the window that t0 M2 could cite — so Dest with
        // its length in x3: the clamp and the diff window both follow it (M26's class). ls passed
        // 32,768 (t0 M2). The dirfd is translated; the directory offset it advances is the host's.
        SYS_GETATTRLISTBULK => row!(P, [Fd, Ptr, Dest(Reg(3)), Scalar, Scalar]),
        // shm_open(const char *name, int oflag, mode_t mode) → a NEW descriptor: guest fds are not
        // files-only.
        SYS_SHM_OPEN => row!(F, [Path, Scalar, Scalar]),
        // ---- sysctl -------------------------------------------------------------------------
        // sysctl(int *name, u_int namelen, void *oldp, size_t *oldlenp, void *newp, size_t newlen)
        // name: namelen ints, and the kernel rejects namelen > CTL_MAXNAME (12, sys/sysctl.h).
        // oldp: the destination is x2 and its length is `*(size_t*)x3`, in guest memory rather
        // than a register — measured via /bin/ps, whose KERN_PROC_ALL buffer runs far past the
        // 64 KiB window (M26). oldlenp: 8 bytes in-out. newp: read for newlen bytes, and the
        // bound is the handler's (rule 5). Census 2026-09-12: 7 of 8 distinct (newp, newlen) rows
        // passed a non-null newp, and M33 t5 measured every one of the 7 (jq, CPython, /bin/ps,
        // ls, date, sh, zsh, sort, sleep, hostname): all are MIB `{0, 3}` — libc's `name2oid`
        // idiom, the name string in newp — with newlen 10..=32, and that handler rejects
        // `newlen >= MAXPATHLEN` with ENAMETOOLONG (bsd/kern/kern_newsysctl.c
        // `sysctl_sysctl_name2oid`, "XXX arbitrary, undocumented"). For any other MIB the
        // built-in handlers `sysctl_root` dispatches to read exactly the oid's own size
        // (`sysctl_io_number`: `SYSCTL_IN(req, pValue, valueSize)`; `sysctl_io_opaque` likewise;
        // `sysctl_io_string` rejects `newlen >= valueSize`) — the general bound. So Ptr, and the
        // KERN_PROC_ALL `Dest` keeps its canary; the day a corpus guest passes newp to a custom
        // handler with no such check is the day this flips to Source under rule 6 (spec §4c).
        SYS_SYSCTL => row!(P, [Ptr, Scalar, Dest(DerefU64(3)), Ptr, Ptr, Scalar]),
        // sysctlbyname — the RAW syscall's shape, not libc's 5-arg wrapper. `sysctlbyname(3)`'s C
        // signature is (name, oldp, oldlenp, newp, newlen), but the kernel entry point behind it
        // takes an extra `namelen` first, exactly like `SYS_SYSCTL`: (name, namelen, oldp, oldlenp,
        // newp, newlen). Measured directly against the live kernel (M29 fix round 1) with a raw
        // `syscall(274, ...)` bypassing libc's wrapper: the 6-arg form on `"kern.ostype"` returns 0
        // with `oldp` filled (`"Darwin"`, `*oldlenp` 7); the naive 5-arg reading of the libc
        // prototype (`oldp` at index 1) returns -1. So `oldp` is index 2 and `oldlenp` index 3 —
        // IDENTICAL to `SYS_SYSCTL`, not "one index lower" as this entry previously (and wrongly)
        // claimed. That wrong claim was never caught here: nothing in the M29 measurement corpus
        // ever dispatched syscall 274 (see the M29 report's Finding B), so a real `sysctlbyname`
        // call would have computed `want` from the first 8 bytes of the destination buffer's own
        // CONTENTS (reading `args[2]`, the actual `oldp`, as if it were `oldlenp`) and treated
        // `namelen` (`args[1]`) as the destination pointer — misdiagnosing a legal call as
        // `[M29 DEREFLEN-UNBACKED]` rather than measuring it. The two rows share one shape because
        // both use the same indices, not despite them differing by one. name: a string of namelen
        // bytes, and the kernel rejects `namelen >= MAXPATHLEN` with ENAMETOOLONG before its
        // copyin (bsd/kern/kern_newsysctl.c `sys_sysctlbyname`) — the cited bound, so Ptr. newp:
        // the same per-handler bound as SYS_SYSCTL's, reached through the same `sysctl_root`.
        // Census 2026-09-12: 274 is dispatched by no corpus guest (0 calls), so both are header
        // truth.
        SYS_SYSCTLBYNAME => row!(P, [Ptr, Scalar, Dest(DerefU64(3)), Ptr, Ptr, Scalar]),
        // getfsstat64(struct statfs *buf, int bufsize, int flags): destination x0, length x1 in
        // BYTES rather than a mount count — the reason this entry is easy to get wrong, since a
        // mount count would be small enough never to matter. It does NOT currently overrun on this
        // machine, and an earlier version of this comment claimed it did. MEASURED at M29 (Task 7)
        // against the live system: `sizeof(struct statfs)` is 2168 bytes and this machine reports
        // 16 mounts, so a full reply is 34,688 bytes and it takes 31 mounts to cross a 65536-byte
        // window. The row is here because the call is structurally able to cross that cap on a
        // machine with more mounts, not because it has been seen to.
        SYS_GETFSSTAT64 => row!(P, [Dest(Reg(1)), Scalar, Scalar]),
        // ---- M33 census rows ------------------------------------------------------------------
        // Every number below is in `tests/census.rs` and had no row before M33 Task 5. Prototypes
        // are the KERNEL's, from xnu-12377.1.9 `bsd/kern/syscalls.master` (the SDK's `unistd.h` and
        // friends describe libc's wrappers, which differ — `gettid` takes two out-pointers,
        // `gettimeofday` a third, `bsdthread_register` seven arguments), so each comment names the
        // xnu file its bound comes from. A row for a call serviced or emulated above the trace is
        // documentation: it never reaches `forwarded_shape`.
        //
        // ---- process / identity ---------------------------------------------------------------
        // exit(int rval): serviced above the trace (record's SYS_EXIT arm).
        SYS_EXIT => row!(P, [Scalar]),
        // getpid(void) / getuid(24) / geteuid(25) / getppid(39) / getegid(43) / getgid(47) /
        // getpgrp(81) / issetugid(327) / thread_selfid(void) → uint64_t / sync(void)
        SYS_GETPID | 24 | 25 | 39 | 43 | 47 | 81 | 327 | SYS_THREAD_SELFID | 36 => row!(P, []),
        // gettid(uid_t *uidp, gid_t *gidp): the SDK declares no `gettid`; the kernel's prototype
        // (syscalls.master) takes two out-pointers and writes 4 bytes through each (`suword`,
        // bsd/kern/kern_prot.c `gettid`) — not the `(void)` the calibration list assumed.
        286 => row!(P, [Ptr, Ptr]),
        // umask(int newmask)
        60 => row!(P, [Scalar]),
        // crossarch_trap(uint32_t name): bsd/kern/kern_crossarch.c `sys_crossarch_trap` — returns
        // EINVAL or ENOTSUP, touches no memory. Issued by every dynamic guest (libSystem init).
        38 => row!(P, [Scalar]),
        // getlogin(char *namebuf, u_int namelen): the kernel clamps namelen to MAXLOGNAME (255,
        // sys/param.h) before its copyout — bsd/kern/kern_prot.c `getlogin`.
        49 => row!(P, [Ptr, Scalar]),
        // gettimeofday(struct timeval *tp, struct timezone *tzp, uint64_t *mach_absolute_time):
        // the kernel prototype has the third, xnu-private out-pointer libsyscall passes; 16, 8
        // and 8 bytes (bsd/kern/kern_time.c `gettimeofday`).
        116 => row!(P, [Ptr, Ptr, Ptr]),
        // getrusage(int who, struct rusage *rusage): a fixed 144-byte struct (sizeof, measured
        // against the SDK; bsd/kern/kern_resource.c `getrusage` copies out `user64_rusage`).
        117 => row!(P, [Scalar, Ptr]),
        // M63: wait4(pid_t pid, int *status, int options, struct rusage *rusage) and its _nocancel twin. The pid
        // and options are numbers (a pid is `Scalar`: M34's lesson), the status is 4 bytes out and the rusage the
        // same 144-byte struct as getrusage's, both NULL-able and both written by the kernel only on success.
        SYS_WAIT4 | SYS_WAIT4_NOCANCEL => row!(P, [Scalar, Ptr, Scalar, Ptr]),
        // getrlimit(u_int which, struct rlimit *rlp) / setrlimit: a fixed 16-byte struct, out for
        // 194 and in for 195 (bsd/kern/kern_resource.c, `copyin(uap->rlp, …, sizeof(struct
        // rlimit))`). getrlimit is serviced above the trace for RLIMIT_STACK (M8), forwarded
        // otherwise.
        SYS_GETRLIMIT | 195 => row!(P, [Scalar, Ptr]),
        // getentropy(void *buffer, size_t size): the kernel rejects size > 256 with EINVAL
        // (bsd/dev/random/randomdev.c `getentropy`, `char buffer[256]`) — the cited bound.
        500 => row!(P, [Ptr, Scalar]),
        // ---- signals (serviced above the trace, M11/M12/M16 — rows are documentation) -----------
        // kill(int pid, int signum, int posix): the kernel's third argument, which libc's stub
        // passes as 1. Serviced above the trace (M11).
        SYS_KILL => row!(P, [Scalar, Scalar, Scalar]),
        // sigaction(int signum, struct __sigaction *nsa, struct sigaction *osa): a 24-byte struct
        // in (handler, trampoline, mask, flags) and a 16-byte struct out (sys/signal.h, sizeof).
        // The handler and trampoline are code addresses the kernel records and never follows.
        SYS_SIGACTION => row!(P, [Scalar, Ptr, Ptr]),
        // sigprocmask(int how, sigset_t *mask, sigset_t *omask): 4 bytes each (sigset_t is a
        // uint32_t on Darwin).
        SYS_SIGPROCMASK => row!(P, [Scalar, Ptr, Ptr]),
        // sigpending(sigset_t *osv): 4 bytes out.
        SYS_SIGPENDING => row!(P, [Ptr]),
        // sigaltstack(const stack_t *nss, stack_t *oss): a fixed 24-byte struct each (sizeof).
        SYS_SIGALTSTACK => row!(P, [Ptr, Ptr]),
        // sigreturn(struct ucontext *uctx, int infostyle, user_addr_t token): the kernel copies in
        // the 56-byte ucontext and then FOLLOWS `uc_mcontext64` for the 816-byte mcontext
        // (bsd/dev/arm/unix_signal.c `sigreturn_copyin_ctx64`) — rule 1, a nested read, so
        // NestedSource even though both pieces are fixed-size. Serviced above the trace (M12) and
        // asserted off the forward path by `is_signal_syscall`, so the view is documentation
        // (EXPECTED_DIFFS). `token` is a value the kernel compares, not a pointer it follows.
        SYS_SIGRETURN => row!(P, [NestedSource, Scalar, Scalar]),
        // __pthread_kill(int thread_port, int sig): xnu-private, serviced above the trace (M16).
        SYS_PTHREAD_KILL => row!(P, [Scalar, Scalar]),
        // __pthread_sigmask(int how, sigset_t *set, sigset_t *oset): xnu-private, 4 bytes each;
        // serviced above the trace (M16).
        SYS_PTHREAD_SIGMASK => row!(P, [Scalar, Ptr, Ptr]),
        // __disable_threadsignal(int value): xnu-private, one scalar. Forwarded today — it is
        // not in `is_signal_syscall` — so the kernel applies it to RETRACE's thread rather than
        // the guest's; the exiting guest thread that issues it never observes the difference.
        // Noted here, not modelled.
        331 => row!(P, [Scalar]),
        // __pthread_canceled(int action): xnu-private, one scalar (SDK `SYS___pthread_canceled
        // 333`). M47: git's run-command issues it through `pthread_setcancelstate` around its
        // maintenance fork (the probe's g36 stopped at this row's absence; g40 passed it). Forwarded
        // like 331 above: the kernel applies it to RETRACE's thread, and retrace never cancels a
        // thread, so the flag it sets is inert. Noted, not modelled.
        333 => row!(P, [Scalar]),
        // ---- threads / workqueue (emulated above the trace, M14/M18 — rows are documentation) ---
        // bsdthread_create(func, func_arg, stack, pthread, flags): xnu-private, shape per
        // SYS_BSDTHREAD_CREATE's doc. func/func_arg/stack are values handed to the new thread's
        // registers; `pthread` is written at a fixed offset (the kernel port, 4 bytes, at
        // pthread + tsd_offset + mach_thread_self_offset — libpthread kern/kern_support.c
        // `_bsdthread_create`; measured at +0xf8, M14). Emulated (M14) at retrace-core's
        // `bsdthread_create` arm, which sits before the generic forward arm — that ordering is
        // the only guard; nothing asserts against forwarding it (measured false at M37), and
        // forwarding it would be whole-process fatal.
        SYS_BSDTHREAD_CREATE => row!(P, [Scalar, Scalar, Scalar, Ptr, Scalar]),
        // bsdthread_terminate(stackaddr, freesize, port, sema_or_ulock): xnu-private, shape per
        // SYS_BSDTHREAD_TERMINATE's doc. stackaddr is a VM range to deallocate, not data;
        // sema_or_ulock a port name or wait-queue key — no user memory is read or written
        // (libpthread `_bsdthread_terminate`). Emulated (M14).
        SYS_BSDTHREAD_TERMINATE => row!(P, [Scalar, Scalar, Scalar, Scalar]),
        // bsdthread_register(threadstart, wqthread, flags, pthread_init_data, pthread_init_data_
        // size, dispatchqueue_offset, tsd_offset): xnu-private; syscalls.master names SEVEN
        // arguments, not the six of the older `(…, pthsize, dummy, targetconc, dispatchqueue_off)`
        // reading. threadstart/wqthread are code addresses the kernel records and never follows;
        // pthread_init_data is a `struct _pthread_registration_data` copied in AND out for
        // MIN(sizeof(data), size) bytes (libpthread `_bsdthread_register`) — a fixed struct.
        // Emulated since M18 Stage 1.
        SYS_BSDTHREAD_REGISTER => row!(P, [Scalar, Scalar, Scalar, Ptr, Scalar, Scalar, Scalar]),
        // workq_open(void): emulated (M18 Stage 2a).
        SYS_WORKQ_OPEN => row!(P, []),
        // workq_kernreturn(int options, user_addr_t item, int affinity, int prio): `item` is
        // opcode-dependent — a count for REQTHREADS, a `struct workq_dispatch_config` copied in
        // for MIN(sizeof(cfg), affinity) bytes for SETUP_DISPATCH (bsd/pthread/pthread_workqueue.c
        // `workq_kernreturn`). Emulated (M18); the box refuses unmeasured opcodes by value.
        SYS_WORKQ_KERNRETURN => row!(P, [Scalar, Ptr, Scalar, Scalar]),
        // kevent_qos(int kq, const struct kevent_qos_s *changelist, int nchanges,
        //   struct kevent_qos_s *eventlist, int nevents, void *data_out, size_t *data_available,
        //   unsigned int flags): xnu-private (bsd/sys/event_private.h). Emulated (M45) as exactly
        // one shape, libdispatch's workqueue-kqueue init (`kqinit_shape`): kq is -1 (a value
        // under KEVENT_FLAG_WORKQ, not a descriptor), the change list is one 72-byte entry, and
        // eventlist/data_out/data_available are NULL — the bounds these kinds cite. No row can
        // describe a FORWARDED kevent_qos (M44 R4: count × size, nested idents); the generic
        // forward arm asserts 374 away, so this row is never consulted by a forward. The row
        // describes the MODELLED workqueue shape: x0 is Scalar because it is the -1 workqueue
        // sentinel. A kevent_qos on a guest kqueue() fd carries a DESCRIPTOR in x0, so a successor
        // that ever forwards a descriptor-based kevent_qos must make x0 an Fd, or it silently
        // forwards a raw guest fd (the M10 class).
        SYS_KEVENT_QOS => row!(P, [Scalar, Ptr, Scalar, Ptr, Scalar, Ptr, Ptr, Scalar]),
        // kevent(int kq, const struct kevent *changelist, int nchanges, struct kevent *eventlist,
        //   int nevents, const struct timespec *timeout) (SDK sys/event.h). M48 §3b: emulated, never
        // forwarded. The model reads and writes nchanges/nevents × 32 bytes through the stage-1 walk,
        // the M45 kevent_qos row's precedent; the generic-arm assert keeps it off the forward path.
        // Unlike 374, x0 IS a descriptor: a guest kqueue() fd, so Fd (EXPECTED_DIFFS).
        SYS_KEVENT => row!(P, [Fd, Ptr, Scalar, Ptr, Scalar, Ptr]),
        // bsdthread_ctl(user_addr_t cmd, arg1, arg2, arg3): xnu-private, cmd-dependent
        // (bsd/pthread/pthread_workqueue.c `bsdthread_ctl`). arg1/arg2 are port names, priorities
        // or resource keys the kernel never dereferences; arg3 is, for QOS_OVERRIDE_DISPATCH
        // (`workq_thread_add_dispatch_override`), a ulock address read with a 4-byte
        // `copyin_atomic32` — the only memory access in the switch, so Ptr with that bound. (For
        // QOS_OVERRIDE_START arg3 is a `resource` key, never dereferenced.) Forwarded; the census
        // saw it from one guest (`panicky`).
        478 => row!(P, [Scalar, Scalar, Scalar, Ptr]),
        // __ulock_wait(uint32_t operation, void *addr, uint64_t value, uint32_t timeout):
        // xnu-private, shape per SYS_ULOCK_WAIT's doc. The kernel reads 4 or 8 bytes at addr
        // (`copyin_atomic32`/`_atomic64`, bsd/kern/sys_ulock.c) to compare against `value`.
        // Emulated (M14).
        SYS_ULOCK_WAIT => row!(P, [Scalar, Ptr, Scalar, Scalar]),
        // __ulock_wake(uint32_t operation, void *addr, uint64_t wake_value): xnu-private, shape
        // per SYS_ULOCK_WAKE's doc. addr is a wait-queue KEY (`ulock_wake`, bsd/kern/sys_ulock.c
        // — no copyin), so Scalar. Emulated (M14).
        SYS_ULOCK_WAKE => row!(P, [Scalar, Scalar, Scalar]),
        // ---- psynch condition variables (M48 §3e): modelled above the trace, never forwarded -----
        // The prototypes are libpthread-539.100.4 `kern/kern_synch.c`'s `_psynch_cvbroad`,
        // `_psynch_cvsignal` and `_psynch_cvwait` (xnu-private; the SDK ships only the numbers),
        // checked against that tag's source. Forwarded, a psynch call acts on the HOST's psynch
        // state keyed by retrace's own addresses and can block or wake the recorder; the generic
        // forward arm asserts every SDK psynch number away (`is_psynch`). `cv` and `mutex` are
        // guest addresses the model uses as KEYS (the box's psynch state is keyed by guest address),
        // never data it reads through the host. Every other psynch number (297–302, 306–309, 312)
        // stays rowless on purpose: M48 refuses them by value before any row is consulted.
        // psynch_cvbroad(user_addr_t cv, uint64_t cvlsgen, uint64_t cvudgen, uint32_t flags,
        //                user_addr_t mutex, uint64_t mugen, uint64_t tid)
        SYS_PSYNCH_CVBROAD => row!(P, [Ptr, Scalar, Scalar, Scalar, Ptr, Scalar, Scalar]),
        // psynch_cvsignal(user_addr_t cv, uint64_t cvlsgen, uint32_t cvugen, int thread_port,
        //                 user_addr_t mutex, uint64_t mugen, uint64_t tid, uint32_t flags)
        SYS_PSYNCH_CVSIGNAL => row!(P, [Ptr, Scalar, Scalar, Scalar, Ptr, Scalar, Scalar, Scalar]),
        // psynch_cvwait(user_addr_t cv, uint64_t cvlsgen, uint32_t cvugen, user_addr_t mutex,
        //               uint64_t mugen, uint32_t flags, int64_t sec, uint32_t nsec)
        SYS_PSYNCH_CVWAIT => row!(P, [Ptr, Scalar, Scalar, Ptr, Scalar, Scalar, Scalar, Scalar]),
        // ---- __semwait_signal (M49 §3f): modelled above the trace, never forwarded ------------------
        // __semwait_signal(int cond_sem, int mutex_sem, int timeout, int relative, int64_t tv_sec,
        //                  int32_t tv_nsec) (SDK sys/syscall.h 334; xnu-private prototype). Every
        // argument is a value: two semaphore port NAMES (keys in retrace's own IPC space, never data
        // the host reads through), two flags and a timespec passed by value. 423 is its `_nocancel`
        // twin and shares the row by the `_nocancel` rule; the box refuses 423 by value.
        SYS___SEMWAIT_SIGNAL | SYS___SEMWAIT_SIGNAL_NOCANCEL => row!(P, [Scalar, Scalar, Scalar, Scalar, Scalar, Scalar]),
        // ---- paths (the kernel stops at PATH_MAX) ---------------------------------------------
        // access(const char *path, int flags)
        33 => row!(P, [Path, Scalar]),
        // pathconf(const char *path, int name)
        191 => row!(P, [Path, Scalar]),
        // readlink(const char *path, char *buf, int count): buf is a destination of `count`
        // bytes, but what the kernel writes is the link's stored target, which `symlink` itself
        // capped at MAXPATHLEN (1024) on the way in (bsd/vfs/vfs_syscalls.c `symlinkat_internal`,
        // `copyinstr(path_data, path, MAXPATHLEN, …)`) — the cited bound, far inside the window.
        58 => row!(P, [Path, Ptr, Scalar]),
        // stat64(const char *path, struct stat *ub) / lstat64: a fixed 144-byte struct (sys/stat.h).
        338 | 340 => row!(P, [Path, Ptr]),
        // getattrlist(const char *path, struct attrlist *alist, void *attributeBuffer, size_t
        //             bufferSize, u_long options): alist is a fixed 24-byte struct (sys/attr.h,
        // sizeof). attributeBuffer is kernel-bounded at ATTR_MAX_BUFFER_LONGPATHS (15,360) exactly
        // as its `fgetattrlist` sibling — same `getattrlist_internal`, same two packers, same
        // ENOMEM-before-copyout gate (bsd/vfs/vfs_attrlist.c) — so Ptr with the bound cited, not
        // Dest: M34 Ruling 1. Corpus maximum measured 2026-09-13: 1,052 bytes (CPython).
        220 => row!(P, [Path, Ptr, Ptr, Scalar, Scalar]),
        // fsgetpath(char *buf, size_t bufsize, fsid_t *fsid, uint64_t objid): the kernel rejects
        // bufsize > MAXLONGPATHLEN (8192) with EINVAL before writing (bsd/vfs/vfs_syscalls.c
        // `fsgetpath_extended`) — the cited bound; fsid is 8 bytes copied in (`sizeof(fsid_t)`),
        // and names a VOLUME, not a descriptor.
        427 => row!(P, [Ptr, Scalar, Ptr, Scalar]),
        // unlink(const char *path): M44 (t0 M3: /bin/ed reaches it, opening then unlinking its own
        // buffer file, e.g. /tmp/ed.mXuuhI).
        10 => row!(P, [Path]),
        // rename(const char *from, const char *to): M44 (t0 M3: the xcrun trio's — desdp,
        // dyld_info, flex — cache rewrite, reached only when xcrun rebuilds its host cache
        // /var/tmp/xcrun_db; Ruling T0-e — host-state-dependent, unlike ed's unlink above).
        128 => row!(P, [Path, Path]),
        // chdir(const char *path): M47 (the 2026-09-30 probe and t0 M4: git calls it for `-C`, and
        // at startup even without `-C`). FORWARDED, and like fchdir (13) below it moves RETRACE's
        // own working directory. On record that is the point: the guest's later relative paths
        // are forwarded too and must resolve where the guest put them. Inert on replay, which
        // forwards nothing (R1). t0 M5 found no relative path retrace opens after the guest starts.
        12 => row!(P, [Path]),
        // mkdir(const char *path, mode_t mode): M47 (git `add`, creating `.git/objects/xx`).
        136 => row!(P, [Path, Scalar]),
        // link(const char *path1, const char *path2): M47 (git `add`, moving a finished object from
        // its temporary name into place).
        9 => row!(P, [Path, Path]),
        // utimes(const char *path, const struct timeval times[2]): M47 (git's object freshen; the
        // probe reached it only after a crashed run left objects behind, and `fsops_dyn` reaches it
        // deterministically). `times` is read for exactly two timevals, 2 × 16 = 32 bytes
        // (bsd/vfs/vfs_syscalls.c `getutimes`, one `copyin` of `sizeof(tv)`), the cited bound —
        // Ptr. NULL means "now".
        138 => row!(P, [Path, Ptr]),
        // ---- M53 §3b rows: the census's filesystem and process calls and their neighbours (t0 M2,
        // `docs/sweep-evidence/2026-10-25-m53-t0/m2-rows.tsv`; the prototypes are the SDK's). Every
        // `Path` stops at PATH_MAX (1024); a descriptor is a `Fd`; the rest are values. -----------
        // unlinkat(int fd, const char *path, int flag)
        472 => row!(P, [Fd, Path, Scalar]),
        // rmdir(const char *path)
        137 => row!(P, [Path]),
        // symlink(const char *path1, const char *path2): the target is stored as a string, capped at
        // MAXPATHLEN by `symlinkat_internal` (the readlink comment above).
        57 => row!(P, [Path, Path]),
        // symlinkat(const char *path1, int fd, const char *path2)
        474 => row!(P, [Path, Fd, Path]),
        // linkat(int fd1, const char *name1, int fd2, const char *name2, int flag)
        471 => row!(P, [Fd, Path, Fd, Path, Scalar]),
        // renameat(int fromfd, const char *from, int tofd, const char *to)
        465 => row!(P, [Fd, Path, Fd, Path]),
        // renameatx_np(int fromfd, const char *from, int tofd, const char *to, unsigned int flags):
        // RENAME_SWAP 2, RENAME_EXCL 4 (sys/stdio.h).
        488 => row!(P, [Fd, Path, Fd, Path, Scalar]),
        // clonefileat(int src_dirfd, const char *src, int dst_dirfd, const char *dst, uint32_t flags)
        462 => row!(P, [Fd, Path, Fd, Path, Scalar]),
        // fclonefileat(int srcfd, int dst_dirfd, const char *dst, uint32_t flags): the FIRST
        // descriptor is the source FILE, the second the destination directory.
        517 => row!(P, [Fd, Fd, Path, Scalar]),
        // mkdirat(int fd, const char *path, mode_t mode)
        475 => row!(P, [Fd, Path, Scalar]),
        // faccessat(int fd, const char *path, int amode, int flag)
        466 => row!(P, [Fd, Path, Scalar, Scalar]),
        // readlinkat(int fd, const char *path, char *buf, size_t bufsize): readlink's (58) buf bound.
        473 => row!(P, [Fd, Path, Ptr, Scalar]),
        // mkfifo(const char *path, mode_t mode)
        132 => row!(P, [Path, Scalar]),
        // chmod(const char *path, mode_t mode) / fchmod(int fd, mode_t mode) /
        // fchmodat(int fd, const char *path, mode_t mode, int flag)
        15 => row!(P, [Path, Scalar]),
        124 => row!(P, [Fd, Scalar]),
        467 => row!(P, [Fd, Path, Scalar, Scalar]),
        // fchmod_extended(int fd, uid_t uid, gid_t gid, int mode, user_addr_t xsecurity) (283)
        // (syscalls.master). `xsecurity` is a kauth_filesec the kernel only READS (NULL for a file with
        // no ACL: measured, copyfile passes NULL), at most a few KiB for an ACL, far inside the diff
        // window; Ptr, as the other fixed-bound readers. uid and gid are -1 for "unchanged", so Scalar.
        // A sentinel `xsecurity` below 16 KiB (`_FILESEC_REMOVE_ACL`) passes through raw, as natively
        // (`prepare_forward_pointers` skips it).
        283 => row!(P, [Fd, Scalar, Scalar, Scalar, Ptr]),
        // chown(const char *path, uid_t, gid_t) / lchown (364) / fchown(int fd, uid_t, gid_t) /
        // fchownat(int fd, const char *path, uid_t, gid_t, int flag)
        16 | 364 => row!(P, [Path, Scalar, Scalar]),
        123 => row!(P, [Fd, Scalar, Scalar]),
        468 => row!(P, [Fd, Path, Scalar, Scalar, Scalar]),
        // chflags(const char *path, __uint32_t flags) / fchflags(int fd, __uint32_t flags)
        34 => row!(P, [Path, Scalar]),
        35 => row!(P, [Fd, Scalar]),
        // truncate(const char *path, off_t length) / ftruncate(int fd, off_t length)
        200 => row!(P, [Path, Scalar]),
        201 => row!(P, [Fd, Scalar]),
        // fsync(int fd) and its `_nocancel` twin (408); fdatasync(int fd) has no libc wrapper.
        95 | 408 => row!(P, [Fd]),
        187 => row!(P, [Fd]),
        // fpathconf(int fd, int name): the result is in the return register.
        192 => row!(P, [Fd, Scalar]),
        // flock(int fd, int operation): LOCK_SH 1, LOCK_EX 2, LOCK_NB 4, LOCK_UN 8. Forwarded only
        // through `Box_::forward_flock`, which refuses an operation that would wait (M53 §3g).
        SYS_FLOCK => row!(P, [Fd, Scalar]),
        // futimes(int fd, const struct timeval *times): two timevals = 32 bytes (`getutimes`, as
        // utimes (138) above); NULL means now.
        139 => row!(P, [Fd, Ptr]),
        // setattrlist(const char *path, struct attrlist *alist, void *attributeBuffer, size_t
        //             bufferSize, unsigned long options) / fsetattrlist(int fd, …) /
        // setattrlistat(int fd, const char *path, …, uint32_t options): alist is a fixed 24 bytes.
        // attributeBuffer is READ, and `setattrlist_internal` answers ENOMEM before any copyin past
        // ATTR_MAX_BUFFER_LONGPATHS (15,360), the cap rows 220 and 577 cite — Ptr with the bound
        // cited, not Source (t0 M2).
        221 => row!(P, [Path, Ptr, Ptr, Scalar, Scalar]),
        229 => row!(P, [Fd, Ptr, Ptr, Scalar, Scalar]),
        524 => row!(P, [Fd, Path, Ptr, Ptr, Scalar, Scalar]),
        // getgroups(int gidsetsize, gid_t grouplist[]): the kernel copies out cr_ngroups * 4 bytes,
        // cr_ngroups <= NGROUPS_MAX 16, so at most 64 (bsd/kern/kern_prot.c `getgroups`); a
        // gidsetsize of 0 writes nothing.
        79 => row!(P, [Scalar, Ptr]),
        // getpgid(pid_t pid) / getsid(pid_t pid) / getpriority(int which, id_t who)
        151 | 310 => row!(P, [Scalar]),
        100 => row!(P, [Scalar, Scalar]),
        // setpriority(int which, id_t who, int prio) (bsd/kern/kern_resource.c, syscalls.master 96):
        // three values, no pointer. Added with getpriority (100, above) by M53 t6.
        96 => row!(P, [Scalar, Scalar, Scalar]),
        // stat64_extended(user_addr_t path, user_addr_t ub, user_addr_t xsecurity, user_addr_t
        // xsecurity_size) (341) and lstat64_extended (342); fstat64_extended(int fd, ub, xsecurity,
        // xsecurity_size) (343) (syscalls.master). `ub` is a struct stat64, a fixed 144 bytes
        // (sys/stat.h) the kernel always writes on success. `xsecurity` is a kauth_filesec buffer
        // bounded by the size_t at `xsecurity_size`, which is read and written back: Dest with its
        // length behind x3, sysctl's `oldp`/`oldlenp` shape. MEASURED, not read (no xnu source on the
        // machine; t6): a NULL xsecurity and size pointer writes only `ub`; a 1024-byte buffer gets the
        // 44-byte filesec of a file with no ACL and 44 is written back; a size of 8 still succeeds and
        // writes 44 back. A NULL length pointer reads as 0 (`oldlen_at`), a window of the heuristic's size.
        341 | 342 => row!(P, [Path, Ptr, Dest(DerefU64(3)), Ptr]),
        343 => row!(P, [Fd, Ptr, Dest(DerefU64(3)), Ptr]),
        // The xattr family (sys/xattr.h). `name` is copied into char[XATTR_MAXNAMELEN + 1 = 128], so
        // at most 128 bytes (bsd/vfs/vfs_syscalls.c). A value or name list is as long as the caller
        // says (the kernel clamps at XATTR_MAXSIZE = INT32_MAX, above the window): Dest to read,
        // Source to set. A size of 0 (or the -1 length query) writes nothing.
        // getxattr(const char *path, const char *name, void *value, size_t size, u_int32_t position,
        //          int options) / fgetxattr(int fd, …)
        234 => row!(P, [Path, Ptr, Dest(Reg(3)), Scalar, Scalar, Scalar]),
        235 => row!(P, [Fd, Ptr, Dest(Reg(3)), Scalar, Scalar, Scalar]),
        // setxattr(const char *path, const char *name, const void *value, size_t size,
        //          u_int32_t position, int options) / fsetxattr(int fd, …)
        236 => row!(P, [Path, Ptr, Source, Scalar, Scalar, Scalar]),
        237 => row!(P, [Fd, Ptr, Source, Scalar, Scalar, Scalar]),
        // removexattr(const char *path, const char *name, int options) / fremovexattr(int fd, …)
        238 => row!(P, [Path, Ptr, Scalar]),
        239 => row!(P, [Fd, Ptr, Scalar]),
        // listxattr(const char *path, char *namebuff, size_t size, int options) / flistxattr(int fd, …)
        240 => row!(P, [Path, Dest(Reg(2)), Scalar, Scalar]),
        241 => row!(P, [Fd, Dest(Reg(2)), Scalar, Scalar]),
        // fork(void): REFUSED since M47, never forwarded. The record arm ahead of the generic
        // forward answers `fork_refusal_errno` (EAGAIN) and writes nothing, on both sides, and the
        // generic arm asserts it never arrives: this row makes `forwarded_shape` accept 2, so the
        // assert is what stands between a missing arm and a real child of retrace. Documentation of
        // the prototype only, as 59's and 244's are.
        2 => row!(P, []),
        // execve(char *fname, char **argp, char **envp): the kernel reads every argv/envp string
        // through the nested pointers — rule 1, NestedSource (EXPECTED_DIFFS; exercised by /bin/sh).
        // Never forwarded: M38 refused it, and since M54 the record arm ahead of the generic forward replaces
        // the guest's image in place (`Event::Exec`, `Box_::exec_image`). It was forwarded from M2 to M37 and
        // failed only because those guest pointers EFAULT in retrace's process; a forwarded exec that
        // SUCCEEDED would replace retrace's own process image. This row is documentation of the prototype
        // only, and what a FAILED exec's replay reads (`prepare_forward_pointers`); nothing consults it for
        // forwarding.
        59 => row!(P, [Path, NestedSource, NestedSource]),
        // ---- descriptors ----------------------------------------------------------------------
        // fchdir(int fd): a descriptor the legacy fd table never translated (EXPECTED_DIFFS;
        // exercised by /bin/ls). Forwarded, and the descriptor now names the guest's file — but
        // a forwarded fchdir changes retrace's OWN working directory, the same recorder-side
        // effect the `__disable_threadsignal` (331) row above names. Noted, not modelled.
        13 => row!(P, [Fd]),
        // pipe(void) → TWO new descriptors, in x0 and x1 (bsd/kern/sys_pipe.c `pipe`, `retval[0]`
        // and `retval[1]`). M38 models the pair: both descriptors are bound (`bind_returned_pair`,
        // read end first) and `x1` is captured as the event's `ret1`; `Ret::FdPair`'s doc has it.
        42 => row!(Ret::FdPair, []),
        // socketpair(int domain, int type, int protocol, int sv[2]) → two NEW descriptors, written through
        // `sv` (M55; bsd/kern/uipc_syscalls.c). The `Ptr` lets `prepare_forward_pointers` answer EFAULT for an
        // unwritable `sv` before any forward, as natively (no descriptor is consumed, t0 p0). The 8 bytes
        // are the kernel's own bound. `Ret::FdPairOut`'s doc has the rest.
        135 => row!(Ret::FdPairOut(3), [Scalar, Scalar, Scalar, Ptr]),
        // kqueue(void) → a NEW descriptor (bsd/kern/kern_event.c `kqueue`). Bound like open's
        // (EXPECTED_DIFFS; exercised by /bin/wait4path). 374 is emulated only for the workqueue
        // kqueue (M45), never on a descriptor; 363 has a row since M48 and is emulated on this
        // descriptor (§3b); 369/375 have no row.
        362 => row!(F, []),
        // ---- memory ---------------------------------------------------------------------------
        // munmap(void *addr, size_t len) / mprotect(addr, len, prot): emulated above the trace
        // (record's SYS_MUNMAP / SYS_MPROTECT arms). addr is a VM range, not data.
        SYS_MUNMAP => row!(P, [Scalar, Scalar]),
        SYS_MPROTECT => row!(P, [Scalar, Scalar, Scalar]),
        // madvise(void *addr, size_t len, int behav): addr is a VM range the kernel neither reads
        // nor writes as data (bsd/kern/kern_mman.c `madvise`: `madvise_sanitize` then
        // `mach_vm_behavior_set(user_map, start, size, …)`, no copyin/copyout). NEVER FORWARDED
        // since M47: the record arm ahead of the generic forward models it by advice
        // (`madvise_effect`, `Box_::guest_madvise`), and the generic arm asserts it never arrives.
        // Forwarded (M2–M46), the host applied `behav` to RETRACE's backing of the guest range. A
        // MADV_FREE_REUSABLE there let the host reclaim pages the guest may later write through
        // stage 2 (the hazard M37 named, first read on /bin/ps; CPython issues 44 `madvise(…, 7)`
        // per run), and a MADV_ZERO wrote 512 KiB past the diff window and stopped the recorder at
        // the guard band (the M47 probe's g33). The row stays for the census and the views, and
        // `Ptr` still says what the argument is: a range, rebased when it was forwarded.
        75 => row!(P, [Ptr, Scalar, Scalar]),
        // shared_region_check_np(uint64_t *start_address): 8 bytes out — serviced above the
        // trace (forced to fail so dyld maps the cache itself).
        SYS_SHARED_REGION_CHECK_NP => row!(P, [Ptr]),
        // map_with_linking_np(const struct mwl_region regions[], uint32_t region_count,
        //                     const struct mwl_info_hdr *link_info, uint32_t link_info_size)
        // (mach/dyld_pager.h `__map_with_linking_np`). regions: read for region_count × 32 bytes,
        // region_count > MWL_MAX_REGION_COUNT (5) rejected (bsd/vm/vm_unix.c
        // `map_with_linking_np`) — Ptr on that bound; the descriptor INSIDE regions[i].mwlr_fd is
        // translated by `translate_mwl_regions`, which no operand index can name. link_info: read
        // for link_info_size bytes, and the only kernel cap is MWL_MAX_LINK_INFO_SIZE = 64 MiB
        // (osfmk/vm/vm_dyld_pager.h, "just a guess for now") — a caller-chosen length with no cap
        // below the window, so rule 4: Source (EXPECTED_DIFFS). The blob carries offsets, not
        // pointers, so it is flat, not nested. MEASURED M33 t5 (jq, CPython, /bin/ps, ls, date,
        // sh, zsh, sort, sleep, hostname): 11 calls, link_info_size 80..=2920 bytes — far inside
        // the window today, so the canary this listing withholds could not have landed inside
        // any measured blob; the kind is the contract, not the measurement, and the call has no
        // destination, so withholding the canary costs nothing (EXPECTED_DIFFS).
        SYS_MAP_WITH_LINKING_NP => row!(P, [Ptr, Scalar, Source, Scalar]),
        // ---- code signing / policy -------------------------------------------------------------
        // csops(pid_t pid, uint32_t ops, void *useraddr, size_t usersize) / csops_audittoken(…,
        // audit_token_t *uaudittoken): `csops_internal` (bsd/kern/kern_proc.c) dispatches on ops
        // (sys/codesign.h). The blob ops — CS_OPS_ENTITLEMENTS_BLOB (7), CS_OPS_BLOB (10),
        // CS_OPS_DER_ENTITLEMENTS_BLOB (16), and IDENTITY/TEAMID (11/14) — copy out up to usersize
        // via `csops_copy_token` (an 8-byte header and ERANGE if usersize is short), and
        // CS_OPS_BLOB is the whole code-signing SuperBlob: one CodeDirectory hash per page of the
        // binary, so hundreds of KiB for a large one. No citable bound below the window → Dest,
        // length x3 (M34). The fixed-size ops write 4 bytes (CS_OPS_STATUS 0, with NO usersize
        // check; VALIDATION_CATEGORY 17), 8 (PIDOFFSET 6) or a struct whose size usersize must
        // equal (CDHASH 5, CDHASH_WITH_INFO 18) — all inside the 64 KiB floor `diff_window` keeps
        // under every Dest (`base.max(…)`), which is what makes a STATUS with usersize 0 still
        // fully captured; do not "fix" that floor away for Dest rows. Corpus, measured 2026-09-13:
        // op 0 with usersize 4 from every dynamic guest, op 16 with 1032 (169: 11 guests, 22
        // dispatches — nine Apple binaries and both CPython invocations; 170: every dynamic
        // guest) — both rows inert for the window, and inert for the clamp too on this corpus:
        // all 202 destinations are on the dyn stack (raw census) and `RETRACE_REGCLAMP=1`
        // prints FIT for each on hello_dyn and jq (M34 fix wave). Contrast the 336 row below,
        // where the clamp DOES fire. The audit token (170, x4) is a fixed 32-byte copyin.
        169 => row!(P, [Scalar, Scalar, Dest(Reg(3)), Scalar]),
        170 => row!(P, [Scalar, Scalar, Dest(Reg(3)), Scalar, Ptr]),
        // csrctl(uint32_t op, void *useraddr, size_t usersize): both ops reject usersize !=
        // sizeof(csr_config_t) (4) with EINVAL (bsd/kern/kern_csr.c `syscall_csr_check` /
        // `syscall_csr_get_active_config`) — the cited bound.
        483 => row!(P, [Scalar, Ptr, Scalar]),
        // __mac_syscall(char *policy, int call, void *arg): policy is `copyinstr`'d into a
        // MAC_MAX_POLICY_NAME (32) buffer (security/mac_base.c `__mac_syscall`) — Path. arg: xnu
        // hands the raw pointer to the policy's `mpo_policy_syscall(p, call, arg)`, and the policy
        // reads a per-call struct of ITS choosing, which may carry pointers the policy WRITES
        // through. AMFI's dyld-policy call (0x5a) takes `{u64 inFlags; u64 *outFlags}` and writes
        // `*outFlags` (the M47 probe's amfi-disasm.txt); Sandbox's call 2 struct holds guest stack
        // pointers at +0 and +16 (sandbox-call2.txt). So NestedDest since M47. Forwarded (M2–M46), a
        // guest address reached the host as a host address; the EFAULT every dyld guest got was
        // luck, because the stack VA fell in retrace's own __PAGEZERO. MODELLED per (policy, call)
        // above the generic forward (`Box_::guest_mac_syscall`); the arm refuses an unmodelled pair
        // by value (`mac_syscall_model`), and the generic arm's `writes_via_nested_pointer` assert
        // is the backstop if the arm is ever removed.
        381 => row!(P, [Path, Scalar, NestedDest]),
        // MAC_SYSCALL_MAGIC (0x8000_0000): not a syscall number. dyld's inline
        // `__mac_syscall("Sandbox", …)` loads this magic into x16 (`movz x16, #0x8000, lsl #16`);
        // only a platform binary may issue it, so retrace-core synthesizes the reply and never
        // forwards it (its `MAC_SYSCALL_MAGIC` arm). The argument shape is __mac_syscall's,
        // NestedDest included since M47.
        0x8000_0000 => row!(P, [Path, Scalar, NestedDest]),
        // proc_info(int32_t callnum, int32_t pid, uint32_t flavor, uint64_t arg, void *buffer,
        //           int32_t buffersize): `proc_info_internal` (bsd/kern/proc_info.c) dispatches on
        // callnum (sys/proc_info_private.h). LISTPIDS (1) copies out min(nprocs+20, buffersize/4)
        // pids; KERNMSGBUF (4) the message buffer up to buffersize; LISTCOALITIONS (11),
        // PIDDYNKQUEUEINFO (13), UDATA_INFO (14) lists bounded by buffersize and a count the
        // kernel owns — none with a citable constant below the window → Dest, length x5 (M34).
        // PIDINFO (2) / PIDFDINFO (3) / PIDFILEPORTINFO (6) / PIDORIGINATORINFO (10) copy out a
        // fixed struct after `if (buffersize < size) return ENOMEM`, so ≤ buffersize always. Two
        // callnums ride under Dest as an over-approximation (M34 Ruling 2): SETCONTROL (5) with
        // PROC_SELFSET_THREADNAME COPIES IN ≤ 63 bytes (MAXTHREADNAMESIZE − 1) — a Source shape
        // bounded 1000× inside the window, so no canary coverage is lost; SET_DYLD_IMAGES (15)
        // transfers nothing ("don't need to copyin the buffer. just setting the buffer range in
        // the task struct" — `proc_set_dyld_images`). Corpus, measured 2026-09-13 (318
        // dispatches, every dynamic guest): callnum 2 flavors 13/17 with 64/56, callnum 5 with 4
        // (the Rust guests naming `main`), callnum 15 with 368 from dyld at pc 0x14000600c — all
        // inside the window, so the row is inert for the window. NOT inert for the clamp: on
        // every dynamic guest (76 of 76) the SET_DYLD_IMAGES destination 0x1ec6f7f80 sits 0x3f80
        // into a shared-cache page whose backing is that one 16 KiB page (`page_in_cache`, one
        // backing per fault), so `host_span` gives avail = 128 against buffersize 368 and the
        // clamp rewrites the forwarded length 368 → 128 — measured, `RETRACE_REGCLAMP=1` on
        // hello_dyn and jq (M34 fix wave): `[M34 REGCLAMP] syscall 336 count 368 avail 128 dest
        // 0x1ec6f7f80 backing [0x1ec6f4000,0x1ec6f8000)`. That is M29's "R1" case (a buffer that
        // legitimately continues into the next backing), the normal geometry for a cache-DATA
        // destination rather than a pathology. No recorded byte changes: the call transfers
        // nothing, and from inside retrace it is rejected before the size is read — retrace's own
        // dyld already made the third and final `task_set_dyld_info` call on retrace's task
        // (osfmk/kern/task.c, "called at most three times … any calls after that are ignored" →
        // KERN_FAILURE → EINVAL in `proc_set_dyld_images`), regardless of pid or size. Owed: the
        // call names RETRACE's task and should be serviced above the trace, not forwarded.
        336 => row!(P, [Scalar, Scalar, Scalar, Scalar, Dest(Reg(5)), Scalar]),
        // task_read_for_pid(mach_port_name_t target_tport, int pid, mach_port_name_t *t): 4 bytes
        // out (bsd/kern/kern_proc.c `task_read_for_pid`, `copyout(…, sizeof(mach_port_name_t))`).
        539 => row!(P, [Scalar, Scalar, Ptr]),
        // ---- spawn ----------------------------------------------------------------------------
        // posix_spawn(pid_t *pid, const char *path, const struct _posix_spawn_args_desc *adesc,
        //             char **argv, char **envp): pid is 4 bytes out. adesc is read as a fixed
        // struct and then the kernel follows attrp, file_actions, port_actions, persona_info and
        // more INSIDE it (bsd/kern/kern_exec.c `posix_spawn`, one `copyin` per member) — rule 1,
        // NestedSource, like argv/envp's strings. Never forwarded: since M54 a child is a
        // ProcessCreation wall and a SETEXEC spawn goes through the exec arm (M54 t4). It was forwarded from M2 to M37 and failed only
        // because those guest pointers EFAULT in retrace's process — a forwarded spawn that
        // succeeded would start a real child of retrace. This row is documentation of the
        // prototype only; nothing consults it for forwarding.
        244 => row!(P, [Ptr, Path, NestedSource, NestedSource, NestedSource]),
        // ---- mach traps (numbers per xnu osfmk/mach/syscall_sw.h; see the constants) ------------
        // _kernelrpc_mach_vm_allocate_trap(target, mach_vm_offset_t *addr, size, flags): 8 bytes
        // in-out (osfmk/ipc/mach_kernelrpc.c). Serviced above the trace (M2: acts on guest IPA).
        MACH_VM_ALLOCATE_TRAP => row!(P, [Scalar, Ptr, Scalar, Scalar]),
        // _kernelrpc_mach_vm_deallocate_trap(target, address, size): serviced above the trace (M2).
        MACH_VM_DEALLOCATE_TRAP => row!(P, [Scalar, Scalar, Scalar]),
        // _kernelrpc_mach_vm_protect_trap(target, address, size, set_maximum, new_protection):
        // serviced above the trace (M2).
        MACH_VM_PROTECT_TRAP => row!(P, [Scalar, Scalar, Scalar, Scalar, Scalar]),
        // _kernelrpc_mach_vm_map_trap(target, mach_vm_offset_t *address, size, mask, flags, prot):
        // 8 bytes in-out. Serviced above the trace (M2).
        MACH_VM_MAP_TRAP => row!(P, [Scalar, Ptr, Scalar, Scalar, Scalar, Scalar]),
        // _kernelrpc_mach_port_deallocate_trap(target, name) /
        // _kernelrpc_mach_port_mod_refs_trap(target, name, right, delta): names and counts.
        MACH_PORT_DEALLOCATE_TRAP => row!(P, [Scalar, Scalar]),
        MACH_PORT_MOD_REFS_TRAP => row!(P, [Scalar, Scalar, Scalar, Scalar]),
        // _kernelrpc_mach_port_construct_trap(target, mach_port_options_t *options, context,
        //                                     mach_port_name_t *name): a fixed 24-byte options
        // struct in, 4 bytes out (osfmk/ipc/mach_kernelrpc.c, `mach_copyin(…, sizeof(options))`).
        MACH_PORT_CONSTRUCT_TRAP => row!(P, [Scalar, Ptr, Scalar, Ptr]),
        // _kernelrpc_mach_port_destruct_trap(target, name, srdelta, uint64_t guard): four values, no
        // pointer (osfmk/kern/syscall_sw.c, `munge_wwwl`). A WRONG guard is a fatal EXC_GUARD on the
        // host, so a guest's own guard is the one forwarded (t0 M2: the probe died with 137).
        MACH_PORT_DESTRUCT_TRAP => row!(P, [Scalar, Scalar, Scalar, Scalar]),
        // mach_reply_port() / thread_self_trap() / task_self_trap() / host_self_trap() /
        // thread_get_special_reply_port(): the result is a port name in x0.
        MACH_REPLY_PORT_TRAP | MACH_THREAD_SELF_TRAP | MACH_TASK_SELF_TRAP | MACH_HOST_SELF_TRAP
        | MACH_THREAD_GET_SPECIAL_REPLY_PORT_TRAP => row!(P, []),
        // semaphore_wait_trap(name) / semaphore_signal_trap(name): a port name. Serviced above the
        // trace (M18 Stage 2b); forwarding either hangs the recorder (see their constants).
        MACH_SEMAPHORE_WAIT | MACH_SEMAPHORE_SIGNAL => row!(P, [Scalar]),
        // host_create_mach_voucher_trap(host, mach_voucher_attr_raw_recipe_array_t recipes,
        //   int recipes_size, mach_port_name_t *voucher): recipes is read for recipes_size, which
        // the kernel rejects above MACH_VOUCHER_ATTR_MAX_RAW_RECIPE_ARRAY_SIZE (5120,
        // mach/mach_voucher_types.h; osfmk/ipc/mach_kernelrpc.c `host_create_mach_voucher_trap`)
        // — the cited bound; voucher is 4 bytes out.
        MACH_HOST_CREATE_MACH_VOUCHER_TRAP => row!(P, [Scalar, Ptr, Scalar, Ptr]),
        // mach_timebase_info_trap(mach_timebase_info_t info): 8 bytes out (osfmk/kern/clock.c).
        // Forwarded — retrace-core has no arm for it; the numer/denom pair is a constant of the
        // machine and lands in the trace as `writes`. (The SYNTHETIC timebase is the CNTVCT read
        // `Box_::run()` emulates, a different thing.)
        MACH_TIMEBASE_INFO_TRAP => row!(P, [Ptr]),
        _ => None,
    }
}

/// The shape of a syscall about to be FORWARDED — loud on an unenumerated one.
///
/// `translate_fds` calls this first, and `translate_fds` is the first statement of
/// `forward_and_diff`, so no syscall reaches the host kernel through the generic forward path
/// without a row: the M10 class ("a forgotten entry forwards a raw guest fd, silently") is
/// structurally closed. Every other view consulted inside `forward_and_diff` is downstream of
/// this check. Record-only by construction — replay never forwards.
pub fn forwarded_shape(num: u64) -> &'static Shape {
    arg_kinds(num).unwrap_or_else(|| panic!(
        "syscall {num} ({}) has no arg_kinds row in crates/retrace-arch/src/lib.rs — it \
         cannot be forwarded unclassified (an untranslated guest fd would act on retrace's own \
         descriptor of that number). Classify each argument from the SDK prototype under the \
         rules in ArgKind's docs and add the row; if a guest in the corpora dispatches it, add the \
         number to tests/census.rs too.", num as i64))
}

/// M50 §3c (B3): the one check both generic forward arms in `record_box` make before
/// `forward_and_diff`, so no guest reaches `forwarded_shape`'s panic, which stays behind it as a
/// backstop (a retrace bug, should it ever fire). It refuses, as a wall:
/// - a syscall or mach trap with no `arg_kinds` row: 325 of the SDK's 458 numbers at M50, until M53
///   adds rows;
/// - a call that writes through a pointer nested in a guest struct (M27), which forwarding would
///   hand the host kernel as a guest address;
/// - a mach semaphore trap the dedicated arms do not model (M18), which forwarded would hang the
///   recorder.
pub fn refusal_before_forward(num: u64) -> Option<Unsupported> {
    let what = syscall_display(num);
    if is_mach_semaphore_trap(num) { return Some(Unsupported::new(WallCategory::Threads, what)); }
    match arg_kinds(num) {
        None => Some(Unsupported::new(unrowed_category(num), what)),
        Some(s) if s.writes_via_nested_pointer() => Some(Unsupported::new(WallCategory::Syscalls,
            format!("{what}, which writes through a pointer inside a struct"))),
        Some(_) => None,
    }
}

/// `proc_info`'s `PROC_INFO_CALL_PIDINFO` and its `PROC_PIDTHREADID64INFO` flavor (`sys/proc_info.h`):
/// a thread looked up by id. Natively it answers a live tid; the ids a guest holds are synthetic
/// (M52 §3c, ruling T2-pidinfo), so a forward would answer a different question in silence.
pub const PROC_INFO_CALL_PIDINFO: u64 = 2;
pub const PROC_PIDTHREADID64INFO: u64 = 15;

/// M52 §3c (T2-pidinfo): the one `proc_info` shape refused before the forward. Other flavors are
/// unchanged. `args` is `proc_info(callnum, pid, flavor, arg, buffer, buffersize)`.
pub fn proc_info_refusal(num: u64, args: &[u64; 8]) -> Option<Unsupported> {
    if num == 336 && args[0] == PROC_INFO_CALL_PIDINFO && args[2] == PROC_PIDTHREADID64INFO {
        return Some(Unsupported::new(WallCategory::Threads,
            "proc_info (syscall 336) PROC_PIDTHREADID64INFO, a thread looked up by id: guest thread ids are synthetic"));
    }
    None
}

/// `ffsctl` (245): the one command measured, `copyfile`'s `0xc00c4114` (IOC_INOUT, 12 bytes, group 'A').
pub const FFSCTL_COPYFILE_CMD: u64 = 0xc00c_4114;

/// M64: `ffsctl`'s data argument is a pointer for an IOC_IN/IOC_OUT command and a plain value for an
/// IOC_VOID one, and the row cannot tell them apart, so every command but the measured one is refused
/// by value before the forward, naming it in hex. `args` is `ffsctl(fd, cmd, data, options)`; the
/// kernel's `cmd` is an `unsigned long`, so the whole register is compared.
pub fn ffsctl_refusal(num: u64, args: &[u64; 8]) -> Option<Unsupported> {
    if num == 245 && args[1] != FFSCTL_COPYFILE_CMD {
        return Some(Unsupported::new(WallCategory::Syscalls, format!(
            "ffsctl (syscall 245) with command {:#x}: retrace admits only copyfile's measured command {:#x}",
            args[1], FFSCTL_COPYFILE_CMD)));
    }
    None
}

/// The wall an unrowed number is (spec §3b). Waiting for another process, or starting one without
/// `fork`'s refusal, is `process-creation`: vfork (66) and waitid (173) (wait4 has a row since M63), from the SDK's
/// `sys/syscall.h`. Anything else is a syscall retrace has no row for yet.
fn unrowed_category(num: u64) -> WallCategory {
    match num {
        66 | 173 => WallCategory::ProcessCreation,
        _ => WallCategory::Syscalls,
    }
}

// fcntl(2) commands (sys/fcntl.h) and the two argument-less ioctl(2) requests (sys/ioctl.h,
// `_IO('f', 1)` / `_IO('f', 2)`) whose third argument's KIND the row cannot state. Numbers from
// the macOS 26 SDK headers; the fcntl set is the M33 census's (jq, CPython, the Apple sweep)
// plus the two dup commands M38 models.
pub const F_DUPFD: u64 = 0;
pub const F_GETFD: u64 = 1;
pub const F_SETFD: u64 = 2;
pub const F_GETFL: u64 = 3;
pub const F_SETFL: u64 = 4;
pub const F_PREALLOCATE: u64 = 42;
pub const F_NOCACHE: u64 = 48;
pub const F_GETPATH: u64 = 50;
pub const F_DUPFD_CLOEXEC: u64 = 67;
pub const F_SETOWN: u64 = 6;
pub const F_NODIRECT: u64 = 62;
pub const F_RDAHEAD: u64 = 45;
pub const F_SINGLE_WRITER: u64 = 76;
pub const F_SETNOSIGPIPE: u64 = 73;
pub const F_SETPROTECTIONCLASS: u64 = 64;
pub const F_ADDFILESIGS_RETURN: u64 = 97;
pub const F_CHECK_LV: u64 = 98;
pub const FIOCLEX: u64 = 0x2000_6601;
pub const FIONCLEX: u64 = 0x2000_6602;

/// The shape of a syscall about to be forwarded, with the ONE refinement `forwarded_shape` cannot
/// make: `fcntl`/`fcntl_nocancel`/`ioctl`'s third argument is an `int` for some commands and a
/// pointer for others, and the row says `Ptr` for all of them. Under `Ptr` the M37 `Scalar`-skip
/// does not apply, so a small integer is probed by `host_span` and would be rewritten if it equalled
/// a mapped IPA (M37 measured that inert on every command seen; M38 closes the class rather than the
/// instance). An UNLISTED command keeps the row's `Ptr` — the default is today's behaviour, not a
/// panic, so a command outside the census cannot newly fail a guest (spec R5). Every other
/// position, and every other syscall, is exactly `forwarded_shape(num)` — loud on an unenumerated
/// number.
pub fn shape_of(num: u64, args: &[u64; 8]) -> &'static Shape {
    use ArgKind::*;
    // `static`, not `const`: the function returns `&'static Shape`, and a static's address is
    // stable (a `&CONST` would be a promoted temporary — fine today, but `ptr::eq` in the test
    // and the row-identity argument want one address).
    static FCNTL_INT: Shape = Shape { args: &[Fd, Scalar, Scalar], ret: Ret::Plain };
    static IOCTL_INT: Shape = Shape { args: &[Fd, Scalar, Scalar], ret: Ret::Plain };
    // FW-2: the rows whose buffer direction follows an op word, as the op's own shape.
    static PROC_INFO_COPYIN: Shape = Shape { args: &[Scalar, Scalar, Scalar, Scalar, Source, Scalar], ret: Ret::Plain };
    static PROC_INFO_NOBUF: Shape = Shape { args: &[Scalar, Scalar, Scalar, Scalar, Scalar, Scalar], ret: Ret::Plain };
    static CSOPS_COPYIN: Shape = Shape { args: &[Scalar, Scalar, Source, Scalar], ret: Ret::Plain };
    static CSOPS_AT_COPYIN: Shape = Shape { args: &[Scalar, Scalar, Source, Scalar, Ptr], ret: Ret::Plain };
    static CSRCTL_COPYIN: Shape = Shape { args: &[Scalar, Source, Scalar], ret: Ret::Plain };
    match num {
        SYS_FCNTL | SYS_FCNTL_NOCANCEL => match args[1] {
            // FW-R2, three ways. (a) Scalar: every `<sys/fcntl.h>` command whose argument is an int or
            // nothing: the descriptor and file flags (0-4), the owner (5, 6), F_FLUSH_DATA and F_CHKCLEAN
            // (40, 41), F_RDAHEAD, F_NOCACHE, F_FULLFSYNC, the freeze pair, F_GLOBAL_NOCACHE (45, 48, 51,
            // 53-55), F_NODIRECT, the protection class pair, F_DUPFD_CLOEXEC, F_SETBACKINGSTORE (a flag),
            // the SIGPIPE pair, F_SINGLE_WRITER, F_GETPROTECTIONLEVEL, F_BARRIERFSYNC, F_SETLEASE (an int),
            // F_GETLEASE (no argument), F_TRANSFEREXTENTS (an fd) and F_NOCACHE_EXT. For a no-argument
            // command the third word is whatever the caller's register held and is not an address.
            0..=6 | 40 | 41 | 45 | 48 | 51 | 53..=55 | 62..=64 | 67 | 70 | 73 | 74 | 76 | 77 | 85 | 106 | 107
            | 110 | 112 => &FCNTL_INT,
            // (b) The file-system-specific base (0x10000 and up) follows the ioctl encoding rule, as the
            // pre-forward check applies to `ioctl`: a pointer when the command carries IOC_IN or IOC_OUT and
            // a length, else an integer.
            c if c >= 0x1_0000 => {
                if c & (IOC_IN | IOC_OUT) != 0 && iocparm_len(c) > 0 { forwarded_shape(num) } else { &FCNTL_INT }
            }
            // (c) Every other command keeps the row's `Ptr`: the header's struct and buffer commands, and any
            // command the header does not list (xnu-private ones). An unknown command that writes through a
            // pointer must never reach the host untranslated (a silent copyout into retrace's own memory);
            // a false EFAULT on a private integer command is the visible, lesser failure, named in Known limits.
            _ => forwarded_shape(num),
        },
        336 => match args[0] {
            PROC_INFO_CALL_SETCONTROL => &PROC_INFO_COPYIN,
            PROC_INFO_CALL_SET_DYLD_IMAGES => &PROC_INFO_NOBUF,
            _ => forwarded_shape(num),
        },
        169 if csops_copies_in(args[1]) => &CSOPS_COPYIN,
        170 if csops_copies_in(args[1]) => &CSOPS_AT_COPYIN,
        483 if args[0] == CSR_SYSCALL_CHECK => &CSRCTL_COPYIN,
        SYS_IOCTL => match args[1] {
            FIOCLEX | FIONCLEX => &IOCTL_INT,
            _ => forwarded_shape(num),
        },
        _ => forwarded_shape(num),
    }
}

/// `sys/proc_info.h`: `PROC_INFO_CALL_SETCONTROL`. `proc_info_internal` copies the buffer IN for
/// `PROC_SELFSET_THREADNAME` (`copyin(buffer, name, min(buffersize, MAXTHREADNAMESIZE - 1))`, bsd/kern/proc_info.c).
pub const PROC_INFO_CALL_SETCONTROL: u64 = 5;
/// `PROC_INFO_CALL_SET_DYLD_IMAGES`: "don't need to copyin the buffer. just setting the buffer range in the
/// task struct" (`proc_set_dyld_images`): nothing is transferred.
pub const PROC_INFO_CALL_SET_DYLD_IMAGES: u64 = 15;
/// `sys/csr.h`: `CSR_SYSCALL_CHECK` is op 0, which `copyin`s a `csr_config_t`; op 1
/// (`CSR_SYSCALL_GET_ACTIVE_CONFIG`) copies out. Measured native, a read-only buffer: op 0 passes the copyin
/// (EPERM past it), op 1 answers EFAULT. The fix brief called the copy-in op 1; native says 0.
pub const CSR_SYSCALL_CHECK: u64 = 0;

/// `csops`' ops (`sys/codesign.h`) that copy their buffer IN: `CS_OPS_SET_STATUS` (1), a 4-byte flags word,
/// and `CS_OPS_SETEXECSEG` (9), a `csops_exec_seg` struct (`csops_internal`, bsd/kern/kern_proc.c). Not
/// measured natively: `SET_STATUS` on the probe's own pid killed the probe.
pub fn csops_copies_in(op: u64) -> bool { matches!(op, 1 | 9) }

/// `dest_buffer`, keyed on the op word the way `shape_of` is: the rows whose buffer the kernel only reads
/// (proc_info `SETCONTROL`, csops `SET_STATUS`/`SETEXECSEG`) or never touches (proc_info `SET_DYLD_IMAGES`)
/// have no destination to size a diff window by or to clamp a length against.
pub fn dest_buffer_for(num: u64, args: &[u64; 8]) -> Option<(usize, DestLen)> {
    let in_only = match num {
        336 => matches!(args[0], PROC_INFO_CALL_SETCONTROL | PROC_INFO_CALL_SET_DYLD_IMAGES),
        169 | 170 => csops_copies_in(args[1]),
        _ => false,
    };
    if in_only { None } else { dest_buffer(num) }
}

/// M51 §3h (C3): is argument `i` of `num` an address range the call acts on, rather than a buffer the
/// kernel reads or writes? Natively an unmapped range there is `ENOMEM` or `EINVAL`, never `EFAULT`,
/// so `Box_::prepare_forward_pointers` leaves it to the kernel. msync's `addr` is `Source` in its row
/// for the canary decision (M30), but it is not a buffer. t0 M6 lists no other forwarded row.
pub fn region_address(num: u64, i: usize) -> bool {
    // msync (65) and msync_nocancel (405): `addr`.
    matches!((num, i), (65 | 405, 0))
}

/// M51 §3h (t0 M6, Ruling T0-h): is argument `i` of `num` an out-pointer natively swallowed when bad:
/// the call returns 0 and writes nothing? `sigpending`'s set is one (measured: ret 0 for a bad
/// pointer), so `Box_::prepare_forward_pointers` skips it and the serviced arm skips the write.
/// `sigprocmask`'s `oldset` behaves the same, but that arm never reaches the pre-forward check: it
/// applies the new mask and checks the write itself.
pub fn ignores_bad_out_pointer(num: u64, i: usize) -> bool {
    matches!((num, i), (SYS_SIGPENDING, 0))
}

/// What the kernel does through a `Ptr` position (M51 §3h, I-1): the classification
/// `Box_::prepare_forward_pointers` needs to know whether a page the program may read but not write is
/// `EFAULT`. `Dest`, `Source` and `Path` rows say it in their kind; `Ptr` does not, so `ptr_use` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrUse {
    /// The kernel only reads through it (`copyin`).
    Reads,
    /// The kernel writes through it (`copyout`), alone or after reading it (an in/out length).
    Writes,
    /// Which one depends on a command or flag word the row cannot see (`fcntl`, `ioctl`, a futex word), so
    /// the check is the weaker one, readability.
    Either,
    /// An address range the call acts on, not a buffer (`madvise`'s `addr`).
    Range,
}

/// M51 §3h (I-1): the use of every `Ptr` position of every row, by `(num, i)`. `None` is an UNCLASSIFIED
/// position, and `every_ptr_position_is_classified` fails on one, so a row cannot be added without
/// saying. Sources: the C prototype in the row's comment (BSD `<sys/*.h>`, whose `const` marks a read),
/// and for the xnu-private calls the kernel's own `copyin`/`copyout` (`bsd/kern/*`, `bsd/vm/vm_unix.c`,
/// `bsd/kern/kern_event.c`, `bsd/kern/pthread_synch.c`). The ambiguous rows:
/// - `fcntl`'s and `ioctl`'s argument, `workq_kernreturn`'s `item`, `bsdthread_ctl`'s `arg3`, the futex
///   word of `__ulock_wait` and the psynch condition variable and mutex words: `Either`, because the
///   command, operation or flag picks the direction;
/// - `recvfrom`'s `addrlen`, `sysctl`'s `oldlenp`, `sendfile`'s `len`, `kevent_qos`'s `data_available`:
///   `Writes`, because each is read and then written back;
/// - `setrlimit`'s `rlp` shares `getrlimit`'s row and is `Reads` (the man pages: `const struct rlimit *`);
/// - emulated calls (`bsdthread_*`, `workq_*`, `kevent*`, `shared_region_check_np`, `madvise`) never reach
///   the check; they are classified by their xnu semantics all the same.
pub fn ptr_use(num: u64, i: usize) -> Option<PtrUse> {
    use PtrUse::*;
    Some(match (num, i) {
        // sendto|nocancel `to`; connect|nocancel `name`; setrlimit `rlp`; utimes `times`; mwl `regions`;
        // csops_audittoken `audittoken`; sigaction `nsa`; sigprocmask and __pthread_sigmask `mask`;
        // sigaltstack `nss`; bsdthread_register `pthread_init_data`; kevent_qos and kevent `changelist`;
        // kevent `timeout`; sysctl and sysctlbyname `name` and `newp`; (f)getattrlist `alist`;
        // getattrlistbulk `alist`; fsgetpath `fsid`.
        (SYS_SENDTO | 413, 4) | (SYS_BIND, 1) | (SYS_CONNECT | SYS_CONNECT_NOCANCEL, 1) | (195, 1) | (138, 1)
        | (SYS_MAP_WITH_LINKING_NP, 0) | (170, 4) | (SYS_SIGACTION, 1)
        | (SYS_SIGPROCMASK | SYS_PTHREAD_SIGMASK, 1) | (SYS_SIGALTSTACK, 0) | (SYS_BSDTHREAD_REGISTER, 3)
        | (SYS_KEVENT_QOS, 1) | (SYS_KEVENT, 1 | 5) | (SYS_SYSCTL | SYS_SYSCTLBYNAME, 0 | 4)
        | (SYS_FGETATTRLIST, 1) | (220, 1) | (SYS_GETATTRLISTBULK, 1) | (427, 2)
        // M53 §3b: futimes `times`; setattrlist and fsetattrlist `alist` and `attributeBuffer`, setattrlistat
        // the same one operand later; the xattr calls' `name`.
        // M64: fchmod_extended `xsecurity`.
        | (283, 4) | (139, 1) | (221 | 229, 1 | 2) | (524, 2 | 3) | (234..=239, 1)
        // The mach traps (negative numbers, which the pre-check never judges): port_construct `options`,
        // host_create_mach_voucher `recipes`.
        | (MACH_PORT_CONSTRUCT_TRAP, 1) | (MACH_HOST_CREATE_MACH_VOUCHER_TRAP, 1) => Reads,
        // recvfrom|nocancel `from` and `fromlen`; sendfile `len`; fstat|fstat64, fstatfs64, fstatat64,
        // statfs64, stat64|lstat64 out-structs; getdirentries64 `basep`; fgetattrlist and getattrlist
        // `attributeBuffer`; sysctl `oldlenp`; gettid's two ids; getlogin `namebuf`; gettimeofday's three;
        // getrusage `rusage`; getrlimit `rlp`; getentropy `buffer`; sigaction `osa`; sigprocmask and
        // __pthread_sigmask `omask`; sigpending `osv`; sigaltstack `oss`; bsdthread_create `pthread`
        // (the kernel stores the child's port); kevent_qos `eventlist`, `data_out`, `data_available`;
        // kevent `eventlist`; readlink `buf`; shared_region_check_np `start_address`; csrctl `useraddr`;
        // fsgetpath `buf`.
        (SYS_RECVFROM | SYS_RECVFROM_NOCANCEL, 4 | 5) | (337, 3) | (SYS_FSTAT | SYS_FSTAT64, 1)
        | (SYS_FSTATFS64, 1) | (SYS_FSTATAT64, 2) | (SYS_STATFS64, 1) | (338 | 340, 1) | (341..=343, 1 | 3)
        | (SYS_GETDIRENTRIES64, 3) | (SYS_FGETATTRLIST, 2) | (220, 2) | (SYS_SYSCTL | SYS_SYSCTLBYNAME, 3)
        | (286, 0 | 1) | (49, 0) | (116, 0..=2) | (117, 1) | (SYS_GETRLIMIT, 1) | (500, 0)
        | (SYS_SIGACTION, 2) | (SYS_SIGPROCMASK | SYS_PTHREAD_SIGMASK, 2) | (SYS_SIGPENDING, 0)
        | (SYS_SIGALTSTACK, 1) | (SYS_BSDTHREAD_CREATE, 3) | (SYS_KEVENT_QOS, 3 | 5 | 6) | (SYS_KEVENT, 3)
        // M53 §3b: getgroups `grouplist`; readlinkat `buf`.
        | (79, 1) | (473, 2)
        // M63: wait4 `status` and `rusage`.
        | (SYS_WAIT4 | SYS_WAIT4_NOCANCEL, 1 | 3)
        | (58, 1) | (SYS_SHARED_REGION_CHECK_NP, 0) | (483, 1) | (427, 0)
        // task_read_for_pid `t` (4 bytes out, bsd/kern/kern_proc.c); posix_spawn `pid` (refused, M38).
        | (539, 2) | (244, 0)
        // M55: socketpair `sv` (two ints out, bsd/kern/uipc_syscalls.c).
        | (SYS_SOCKETPAIR, 3)
        // M65: accept `addr` and `addrlen`; getsockname and getpeername `name` and `namelen`; getsockopt
        // `val` and `avalsize`.
        | (SYS_ACCEPT | SYS_ACCEPT_NOCANCEL | SYS_GETSOCKNAME | SYS_GETPEERNAME, 1 | 2) | (SYS_GETSOCKOPT, 3 | 4)
        // The mach traps: vm_allocate and vm_map `address`, port_construct and host_create_mach_voucher
        // `name` and `voucher`, mach_timebase_info `info`.
        | (MACH_VM_ALLOCATE_TRAP, 1) | (MACH_VM_MAP_TRAP, 1) | (MACH_PORT_CONSTRUCT_TRAP, 3)
        | (MACH_HOST_CREATE_MACH_VOUCHER_TRAP, 3) | (MACH_TIMEBASE_INFO_TRAP, 0)
        // M64: ffsctl `data`; only copyfile's IOC_INOUT command is admitted, so the kernel writes through it.
        | (245, 2) => Writes,
        (SYS_FCNTL | SYS_FCNTL_NOCANCEL, 2) | (SYS_IOCTL, 2) | (SYS_WORKQ_KERNRETURN, 1) | (478, 3)
        | (SYS_ULOCK_WAIT, 1) | (SYS_PSYNCH_CVBROAD, 0 | 4) | (SYS_PSYNCH_CVSIGNAL, 0 | 4)
        | (SYS_PSYNCH_CVWAIT, 0 | 3) => Either,
        (75, 0) => Range,
        _ => return None,
    })
}

/// M51 §3h: is argument `i` of `num` a pointer the kernel WRITES through (`PtrUse::Writes`)? A page the
/// program may read but not write is `EFAULT` there, as natively.
pub fn writes_through_ptr(num: u64, i: usize) -> bool {
    ptr_use(num, i) == Some(PtrUse::Writes)
}

/// M51 §3h (Ruling T7-straddle): the fixed `sizeof` the kernel copies through argument `i` of `num`, for
/// the serviced calls whose struct size is part of the ABI: `sigaction`'s `act` (24) and `oact` (16),
/// `sigaltstack`'s `ss` and `oss` (24 each). `Box_::prepare_forward_pointers` checks such a pointer over
/// its whole span; a count-bearing buffer is checked at its first page only.
pub fn fixed_span(num: u64, i: usize) -> Option<usize> {
    match (num, i) {
        (SYS_SIGACTION, 1) => Some(24),
        (SYS_SIGACTION, 2) => Some(16),
        (SYS_SIGALTSTACK, 0 | 1) => Some(24),
        _ => None,
    }
}

/// Is position `i` of `num` a pointer retrace itself dereferences to answer the call (FW-1)? Those arms
/// read or write through it with no host kernel behind them to answer a bad one, so
/// `Box_::prepare_forward_pointers` must judge every nonzero value, near-NULL and tagged ones included.
/// Everywhere else a value below 16 KiB or with a tag byte may be an integer argument (an `ioctl` or `fcntl`
/// operand) and goes to the host, which answers it.
pub fn serviced_pointer(num: u64, i: usize) -> bool {
    fixed_span(num, i).is_some()
        || matches!((num, i), (SYS_SIGPROCMASK, 1 | 2) | (SYS_SIGPENDING, 0) | (SYS_GETRLIMIT, 1))
}

/// `fcntl(fd, F_DUPFD | F_DUPFD_CLOEXEC, min)` — the descriptor-producing fcntl commands, which
/// `forward_and_diff` short-circuits into `guest_fcntl_dupfd` and replay mirrors with
/// `FdTable::dup_from` (M38). `min` is a GUEST minimum and never reaches the host.
pub fn is_fcntl_dupfd(num: u64, args: &[u64; 8]) -> bool {
    (num == SYS_FCNTL || num == SYS_FCNTL_NOCANCEL) && (args[1] == F_DUPFD || args[1] == F_DUPFD_CLOEXEC)
}

/// Which operand indices of `num` hold a GUEST file descriptor. View over `arg_kinds`; empty for
/// an unenumerated syscall (the loud check is `forwarded_shape`, upstream of every caller in the
/// forward path).
pub fn fd_operands(num: u64) -> impl Iterator<Item = usize> {
    arg_kinds(num).into_iter().flat_map(Shape::fd_operands)
}
/// A C `int` descriptor arrives in `w<n>`, and the upper half of `x<n>` is whatever the caller left there (Rust
/// packs two descriptors into one register). Only the low 32 bits name the descriptor, as the kernel reads it.
/// `Box_::run` and `Box_::step` apply this to every descriptor operand of a trap before anything reads it, so
/// record, replay and every model (the fd table, the guest pipes, the console checks) see one width. `-1` and
/// `AT_FDCWD` stay negative as an `i32`.
pub fn normalize_fd_operands(num: u64, args: &mut [u64; 8]) {
    for i in fd_operands(num) { args[i] = args[i] as u32 as u64; }
    // M63 final M7: the descriptor-valued Scalars are `int`s too: dup2's target slot, and F_DUPFD's minimum.
    if num == SYS_DUP2 { args[1] = args[1] as u32 as u64; }
    if is_fcntl_dupfd(num, args) { args[2] = args[2] as u32 as u64; }
}
/// Does `num`'s RETURN value need binding to a fresh guest fd slot? View over `arg_kinds`.
pub fn allocates_fd(num: u64) -> bool { arg_kinds(num).is_some_and(Shape::allocates_fd) }
/// May the call pass real time, or wait for something outside the program, before it answers? A sleep, a condition variable, a poll or kevent, a wait for a signal,
/// a parked thread, a timed semaphore wait.
pub fn may_wait(num: u64) -> bool {
    matches!(num, 93 | 111 | 230 | 305 | 334 | 363 | 368 | 369 | 374 | 394 | 395 | 407 | 410 | 417 | 423) || num == MACH_SEMAPHORE_TIMEDWAIT
}
/// Does `num` return TWO new descriptors in `x0`/`x1` (`pipe`)? View over `arg_kinds`. The pair
/// is bound by `Box_::bind_returned_pair`, never by `bind_returned_fd`, and `x1` is written on
/// both sides only for a row this answers true for (M38).
pub fn returns_fd_pair(num: u64) -> bool { arg_kinds(num).is_some_and(|s| s.ret == Ret::FdPair) }
/// Does `num` write two new descriptors through a pointer argument (`socketpair`)? The index of that
/// argument. View over `arg_kinds`. M55: bound by `Box_::bind_returned_pair`, rewritten in guest memory,
/// and recorded as the call's own write.
pub fn returns_fd_pair_out(num: u64) -> Option<usize> {
    match arg_kinds(num)?.ret { Ret::FdPairOut(i) => Some(i), _ => None }
}
/// The destination buffer `num` fills, as `(argument index, where its length lives)`. View.
pub fn dest_buffer(num: u64) -> Option<(usize, DestLen)> { arg_kinds(num)?.dest_buffer() }
/// Refused-by-value family: a destination behind a nested guest pointer. View.
pub fn writes_via_nested_pointer(num: u64) -> bool {
    arg_kinds(num).is_some_and(Shape::writes_via_nested_pointer)
}
/// Does the host kernel READ guest memory through this call, in an amount no window bounds? View.
pub fn reads_guest_buffer(num: u64) -> bool { arg_kinds(num).is_some_and(Shape::reads_guest_buffer) }

pub const SYS_SYSCTL: u64 = 202;
pub const SYS_GETRLIMIT: u64 = 194;
/// sysctl top-level: `CTL_KERN` (`sys/sysctl.h`).
pub const CTL_KERN: u32 = 1;
/// `sys/sysctl.h:276` — "LP64 user stack query". Forwarding this hands the guest the HOST
/// process's ASLR'd stack address; retrace must answer it from the guest's own geometry.
pub const KERN_USRSTACK64: u32 = 59;

/// `sys/resource.h:446`.
pub const RLIMIT_STACK: u64 = 3;
/// `sys/resource.h:458` — libc ORs this in for strict-POSIX `getrlimit`; the guest is observed
/// passing `0x1003`, so the resource must be masked before comparison.
pub const RLIMIT_POSIX_FLAG: u64 = 0x1000;

/// BSD errno: an argument the kernel rejects (a MAP_FIXED address outside the address space).
pub const EINVAL: u64 = 22;
/// `ENOMEM`: no address space to place an anonymous mapping (M57 t8).
pub const ENOMEM: u64 = 12;
/// `<mach/vm_statistics.h>`: `mach_vm_map`/`mach_vm_allocate` flags. FIXED is the absence of ANYWHERE.
pub const VM_FLAGS_ANYWHERE: u64 = 0x1;
/// `VM_FLAGS_OVERWRITE`: a FIXED request replaces what it covers instead of answering `KERN_NO_SPACE` (M52 §3b).
pub const VM_FLAGS_OVERWRITE: u64 = 0x4000;
/// `<mach/kern_return.h>`: `KERN_INVALID_ADDRESS`, `KERN_PROTECTION_FAILURE`, `KERN_NO_SPACE` (M52 §3b, t0 M2/M3).
pub const KERN_INVALID_ADDRESS: u64 = 1;
pub const KERN_PROTECTION_FAILURE: u64 = 2;
pub const KERN_NO_SPACE: u64 = 3;
/// `<sys/errno.h>`: bad address. M51 §3h: a pointer the program could not pass natively.
pub const EFAULT: u64 = 14;
/// `<sys/errno.h>`: no such process. M51 §3g: `__pthread_kill(port, 0)` for a port no live thread holds.
pub const ESRCH: u64 = 3;
/// `EINTR` (SDK `sys/errno.h:91`): an interrupted wait. M48's `psynch_cvwait` model names it.
pub const EINTR: u64 = 4;
/// `ETIMEDOUT` (SDK `sys/errno.h:177`): a timed `psynch_cvwait` whose deadline passed. libpthread
/// reads a failed wait's errno as `err & 0xff`, so the kernel ORs `ECVCLEARED`/`ECVPREPOST` into it.
pub const ETIMEDOUT: u64 = 60;

pub const LC_LOAD_DYLINKER: u32 = 0xe;
pub const FAT_MAGIC: u32 = 0xcafe_babe;      // big-endian on disk; read with from_be
pub const FAT_MAGIC_64: u32 = 0xcafe_babf;
pub const CPU_TYPE_ARM64: u32 = 0x0100_000c;
pub const CPU_SUBTYPE_ARM64E: u32 = 2;
pub const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
pub const PSTATE_C: u64 = 1 << 29;           // carry bit in NZCV (SPSR_EL1 / CPSR)

pub fn ec_of(esr_el2: u64) -> Ec {
    match ((esr_el2 >> 26) & 0x3f) as u8 {
        0x15 => Ec::Svc,
        0x16 => Ec::Hvc,
        0x18 => Ec::SysReg,
        0x32 | 0x33 => Ec::SoftStep,
        0x30 | 0x31 => Ec::Breakpoint,
        0x34 | 0x35 => Ec::Watchpoint,
        0x24 | 0x25 => Ec::DataAbort,
        0x20 | 0x21 => Ec::InstrAbort,
        other => Ec::Other(other),
    }
}

/// If `insn` is an AArch64 pointer-authentication AUT* instruction whose authenticated result
/// lands in a destination register — the `AUTIA/AUTIB/AUTDA/AUTDB` register-modifier variants and
/// their `AUTIZA/AUTIZB/AUTDZA/AUTDZB` zero-modifier forms — return that register number (Rd).
/// Returns None otherwise. Used to emulate a B-family auth that FEAT_FPAC-faulted by stripping Rd
/// to canonical (see `Box_::try_emulate_fpac_auth`). Combined auth-and-{branch,load} forms
/// (`braab`/`ldrab`/…) have no Rd to fix and are intentionally NOT matched (they fail loud).
pub fn decode_aut_rd(insn: u32) -> Option<u32> {
    // "Data-processing (1 source)" PAC encodings: [31:10] fixed per op, [9:5] Rn, [4:0] Rd.
    match insn & 0xFFFF_FC00 {
        0xDAC1_1000 | 0xDAC1_1400 | 0xDAC1_1800 | 0xDAC1_1C00   // AUTIA/AUTIB/AUTDA/AUTDB Xd,Xn
        | 0xDAC1_3000 | 0xDAC1_3400 | 0xDAC1_3800 | 0xDAC1_3C00 // AUTIZA/AUTIZB/AUTDZA/AUTDZB Xd
            => Some(insn & 0x1F),
        _ => None,
    }
}

// ---- M42-llsc --------------------------------------------------------------------------------

/// M42: an AArch64 exclusive-monitor instruction. `size` is the bytes of ONE element (1, 2, 4 or 8);
/// a pair moves two. Register fields are raw, so 31 means XZR/WZR in `rs`/`rt`/`rt2` and SP in `rn`,
/// as the architecture reads them. `rt2` is 31 for the single forms, where the field is
/// should-be-one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclInsn {
    /// `LDXR`/`LDAXR` (B, H, W, X) and `LDXP`/`LDAXP` (W, X).
    Load { size: u8, pair: bool, rt: u32, rt2: u32, rn: u32 },
    /// `STXR`/`STLXR` (B, H, W, X) and `STXP`/`STLXP` (W, X). `rs` receives the status.
    Store { size: u8, pair: bool, rs: u32, rt: u32, rt2: u32, rn: u32 },
    /// `CLREX`, any CRm.
    Clrex,
}

/// M42: decode `insn` as a load-exclusive, a store-exclusive or `CLREX`, or None.
///
/// The load/store-exclusive class is `size:2 001000 o2 L o1 Rs o0 Rt2 Rn Rt` with `o2 == 0`:
/// - `o2 == 1` is `LDAR`/`STLR`/`LDLAR`/`STLLR` and the single-register CAS family, which never touch
///   the monitor.
/// - A pair (`o1 == 1`) exists only with `size<1> == 1`. `size<1> == 0` with `o1 == 1` is CASP, which
///   the pair masks exclude by requiring bit 31.
pub fn decode_excl(insn: u32) -> Option<ExclInsn> {
    if insn & 0xFFFF_F0FF == 0xD503_305F { return Some(ExclInsn::Clrex); }
    let (rt, rn, rt2, rs) = (insn & 0x1F, (insn >> 5) & 0x1F, (insn >> 10) & 0x1F, (insn >> 16) & 0x1F);
    let single = 1u8 << (insn >> 30);                        // size<1:0>: 1, 2, 4, 8 bytes
    let paired: u8 = if (insn >> 30) & 1 == 1 { 8 } else { 4 }; // size<0> is sz: X or W elements
    if insn & 0x3FE0_0000 == 0x0840_0000 { return Some(ExclInsn::Load { size: single, pair: false, rt, rt2: 31, rn }); }
    if insn & 0xBFE0_0000 == 0x8860_0000 { return Some(ExclInsn::Load { size: paired, pair: true, rt, rt2, rn }); }
    if insn & 0x3FE0_0000 == 0x0800_0000 { return Some(ExclInsn::Store { size: single, pair: false, rs, rt, rt2: 31, rn }); }
    if insn & 0xBFE0_0000 == 0x8820_0000 { return Some(ExclInsn::Store { size: paired, pair: true, rs, rt, rt2, rn }); }
    None
}

/// M42: true if the instruction after `insn` cannot be reached from it by falling through. That
/// covers three classes:
/// - `B`/`BL`;
/// - a branch to a register (`BR`/`BLR`/`RET`/`ERET` and their PAC forms);
/// - an exception-generating instruction (`SVC`/`HVC`/`SMC`/`BRK`/`HLT`/`DCPS`).
///
/// A conditional branch (`B.cond`, `CBZ`/`CBNZ`, `TBZ`/`TBNZ`) falls through when not taken, so it is
/// not a barrier. The §3d backward scan never infers across a barrier.
pub fn is_fallthrough_barrier(insn: u32) -> bool {
    insn & 0x7C00_0000 == 0x1400_0000       // B, BL
        || insn & 0xFE00_0000 == 0xD600_0000 // branch to register, including the 0xD7 PAC forms
        || insn & 0xFF00_0000 == 0xD400_0000 // exception generation
}

// ---- M11-signals ---------------------------------------------------------------------------
// Numbers resolved from $(xcrun --show-sdk-path)/usr/include/sys/syscall.h, never from memory.
// The `_nocancel` pairing rule (M10) was checked and yields nothing here: the only `_nocancel`
// signal syscalls are sigsuspend_nocancel(410) and __sigwait_nocancel(422), and both pair with
// calls M11 asserts on anyway — so no SERVICED call has a silent-fallthrough twin.
//
// Measured surface (Task 1 Step 0, RETRACE_TRACE=1 full histograms over hello_dyn/hello_rust/jq):
// of all twelve numbers below, ONLY sigaction(46) is exercised, 3x and by hello_rust alone. That
// zero-count is the evidence each assert in record's dispatch rests on.
pub const SYS_GETPID: u64 = 20;
pub const SYS_KILL: u64 = 37;
/// flock(2) (sys/fcntl.h): `LOCK_NB` makes the call fail with `EWOULDBLOCK` instead of waiting (M53 §3g).
pub const SYS_FLOCK: u64 = 131;
pub const LOCK_NB: u64 = 4;
pub const EWOULDBLOCK: u64 = 35;
pub const SYS_SIGACTION: u64 = 46;
pub const SYS_SIGPROCMASK: u64 = 48;
pub const SYS_SIGPENDING: u64 = 52;
pub const SYS_SIGALTSTACK: u64 = 53;
pub const SYS_SIGSUSPEND: u64 = 111;
/// `sigsuspend_nocancel` (M53 §3f): `pause()` and `sigsuspend()` issue one or the other.
pub const SYS_SIGSUSPEND_NOCANCEL: u64 = 410;
/// `setitimer(which, itv, oitv)` and `getitimer(which, itv)` (M53 §3f). **Never forwarded**: the
/// host would arm retrace's own timer and its SIGALRM would end the recorder (C5).
pub const SYS_SETITIMER: u64 = 83;
pub const SYS_GETITIMER: u64 = 86;
/// `which` of `setitimer`/`getitimer` (`sys/time.h`). Only `ITIMER_REAL` is modelled; the other two
/// count CPU time, which the synthetic clock does not have.
pub const ITIMER_REAL: u64 = 0;
pub const ITIMER_VIRTUAL: u64 = 1;
pub const ITIMER_PROF: u64 = 2;
/// `SIGALRM`, the signal `ITIMER_REAL` raises.
pub const SIGALRM: u64 = 14;
/// `SIGPIPE`, raised by a write that returns `EPIPE` (M55).
pub const SIGPIPE: u64 = 13;
/// M63: a child spawn is refused while the guest has a handler for it.
pub const SIGCHLD: u64 = 20;
pub const SYS_SIGRETURN: u64 = 184;
/// xnu's `sigreturn` infostyle values libplatform's `longjmp`/`siglongjmp` pass (through `_sigunaltstack`) to set
/// or clear the thread's on-alternate-stack flag. Not in the SDK headers; measured natively on 2026-11-17 (both return 0).
pub const UC_SET_ALT_STACK: u32 = 0x4000_0000;
pub const UC_RESET_ALT_STACK: u32 = 0x8000_0000;
/// True for `sigreturn(NULL, UC_SET_ALT_STACK | UC_RESET_ALT_STACK, _)`. xnu compares only the low 32 bits of
/// the infostyle, and looks at it before the context pointer.
pub fn is_sigreturn_altstack_flag(args: &[u64; 8]) -> bool {
    args[0] == 0 && matches!(args[1] as u32, UC_SET_ALT_STACK | UC_RESET_ALT_STACK)
}
pub const SYS_PTHREAD_KILL: u64 = 328;
pub const SYS_PTHREAD_SIGMASK: u64 = 329;
pub const SYS_SIGWAIT: u64 = 330;
/// `bsdthread_create(func, func_arg, stack, pthread, flags)`. **Never forwarded** — the host would
/// create a real thread inside retrace's own process, starting at a GUEST address. M14 emulates it.
pub const SYS_BSDTHREAD_CREATE: u64 = 360;
/// `bsdthread_terminate(stackaddr, freesize, port, sem)` — a guest thread's exit.
pub const SYS_BSDTHREAD_TERMINATE: u64 = 361;
/// `bsdthread_register(threadstart, wqthread, flags, pthread_init_data, pthread_init_data_size,
/// dispatchqueue_offset, tsd_offset)` — seven arguments per xnu `syscalls.master`, with `flags`
/// at index 2 (not the older six-argument `(…, pthsize, dummy, targetconc, dispatchqueue_off)`
/// reading; see its `arg_kinds` row). Already fires on EVERY dynamic guest since M7, unremarked;
/// `threadstart` is the address a new thread must be entered at.
pub const SYS_BSDTHREAD_REGISTER: u64 = 366;
/// `workq_open()` — brings up the process's kernel workqueue. **Never forwarded** (M18 Stage 2a):
/// the host would bring up a real workqueue for RETRACE's own process, and the `REQTHREADS` that
/// follows would then start a real worker thread inside the recorder, which jumps to address 0.
/// `Box_::guest_workq_open` emulates it. It first fired once M18 Stage 1 stopped forwarding
/// `bsdthread_register` — before that it had never fired at all, and the doc here said so.
/// Measured order is `kernreturn(0x400)` -> `open` -> `kernreturn(0x20)`, so a `workq_kernreturn`
/// precedes the `workq_open` (M18 Task 6, `stage2-measurements.md` §2 — Stage 1's measurement, which
/// is an UNTRACKED working-tree artifact under `.superpowers/sdd/2026-08-20-retrace-m18-workq/` and
/// so is absent from a fresh clone; Stage 2b's, cited below, was relocated into `docs/` for exactly
/// that reason. The same order is restated in `docs/status-log.md`'s M18 Stage 1 section, which is
/// tracked).
pub const SYS_WORKQ_OPEN: u64 = 367;
/// `workq_kernreturn(options, item, affinity, prio)` — the workqueue's whole control surface: a
/// worker parks, returns, and is dispatched through it. **Never forwarded** for the reason
/// `SYS_WORKQ_OPEN` gives; `Box_::guest_workq_kernreturn` dispatches on `args[0]` and refuses by
/// value every operation word no run has measured. Two have: `0x400` (dispatch setup) and `0x20`
/// (request threads), each once per run, measured M18 Task 6 and re-measured with a permissive
/// REQTHREADS stub in Task 4 without a third appearing
/// (`docs/superpowers/specs/2026-08-21-retrace-m18-stage2b-measurements.md` §5). That is a floor,
/// not a ceiling: the park/return opcodes a *running* worker issues cannot be enumerated until
/// Stage 2b makes one run.
pub const SYS_WORKQ_KERNRETURN: u64 = 368;
/// `kevent_qos(int kq, const struct kevent_qos_s *changelist, int nchanges, struct kevent_qos_s
/// *eventlist, int nevents, void *data_out, size_t *data_available, unsigned int flags)`. This is
/// xnu's private `bsd/sys/event_private.h`; the SDK carries only the number. **Never forwarded**
/// (M45): with `KEVENT_FLAG_WORKQ` the kernel resolves `kq` to the PROCESS's workqueue kqueue,
/// allocating it if absent (`kern_event.c` `kevent_get_kqwq`), which is retrace's own, the class
/// `SYS_WORKQ_OPEN` names (M44 t0 M1). `Box_::guest_kevent_qos` models three shapes,
/// libdispatch's workqueue-kqueue init (`kqinit_shape`), its memory-pressure registration and its
/// manager poke, classified by `kevent_qos_shape` (M46), and refuses every other by value.
pub const SYS_KEVENT_QOS: u64 = 374;
/// `thread_selfid()` — already fires and already survives.
pub const SYS_THREAD_SELFID: u64 = 372;
/// `__ulock_wait(operation, addr, value, timeout_us)` — the primitive `__pthread_join`'s retry
/// loop blocks on (M14 Task 1, pinned by disassembly of `___ulock_wait`'s `mov x16, #0x203; svc
/// #0x80` and cross-checked against the SDK's `sys/syscall.h`). `psynch_cvwait` and Mach
/// `semaphore_wait` do not appear anywhere in `__pthread_join`; `___semwait_signal_nocancel` does,
/// but strictly downstream of this call's retry loop, gated on state a plain join never sets.
pub const SYS_ULOCK_WAIT: u64 = 515;
/// `__ulock_wake(operation, addr, wake_value)` — the other half of the pair `SYS_ULOCK_WAIT`
/// services, pinned the same way (disassembly of `___ulock_wake`'s `mov x16, #0x204; svc #0x80`
/// — M14 Task 8 fix round 1, I-1). While re-pinning it, the same method also caught a stale claim
/// in this constant's neighbour's doc and in Task 1's report: their "candidate list" labels 516 as
/// `__ulock_wait2` — but `___ulock_wait2` actually disassembles to `mov x16, #0x220` (544), not
/// 516. 516 is `__ulock_wake`, confirmed directly, not inferred.
///
/// UNMEASURED beyond the number: Task 1 measured only the WAIT side of `__pthread_join`; nothing
/// in this milestone has measured what address the EXITING thread wakes on, or even confirmed it
/// calls this at all. Deliberately unmodelled — asserted in `retrace-core`'s record dispatch
/// rather than forwarded, which would issue a real `__ulock_wake` from retrace's own process
/// against a guest address, the exact hazard `SYS_ULOCK_WAIT`'s own doc cites, applied to its
/// pair. Assigned to M14 Task 9 (measure the exit-side wake address first).
pub const SYS_ULOCK_WAKE: u64 = 516;
pub const SYS_TERMINATE_WITH_PAYLOAD: u64 = 520;
pub const SYS_ABORT_WITH_PAYLOAD: u64 = 521;

// ---- Mach traps ---------------------------------------------------------------------------
// Mach traps arrive as `svc #0x80` with a NEGATIVE selector in x16, so these are stored as their
// two's-complement `u64` — the form `Stop::Syscall { num, .. }` actually carries, and the form
// `retrace-core`'s own `MACH_MSG2`/`MACH_TASK_SELF` already use.

/// The mach semaphore **wait** trap, `-36`. `dispatch_semaphore_wait`'s slow path reaches it via
/// `_dispatch_sema4_wait` -> `semaphore_wait` -> `b _semaphore_wait_trap`.
///
/// M18 Stage 2b Task 1 §3a **CONFIRMED** the predecessor document's prediction: it is not merely
/// attributed any more, it is read off libsystem_kernel's own stub on this machine
/// (`_semaphore_wait_trap: mov x16, #-0x24; svc #0x80`), with `_mach_msg2_trap`'s `#-0x2f` in the
/// same table cross-checking the numbering against the existing `MACH_MSG2 = -47`. Stage 2a
/// independently observed the trap itself, twice, at `pc=0x1804adbb0` carrying the port name its
/// preceding `semaphore_create` minted.
///
/// **Never forwarded.** Forwarding blocks retrace's OWN process forever on a semaphore only the
/// guest's worker could signal — measured, not theorised: both Stage 2a measurement runs hung
/// there and produced zero bytes of guest stdout. Its return value must be `0`; `0xe` makes
/// libdispatch re-issue the trap forever and everything else is fatal (§3).
pub const MACH_SEMAPHORE_WAIT: u64 = (-36i64) as u64;

/// The mach semaphore **signal** trap, `-33` — the wake half of the pair, reached from
/// `_dispatch_sema4_signal`. Task 1 §3a CONFIRMED this prediction the same way, from
/// `_semaphore_signal_trap: mov x16, #-0x21; svc #0x80`.
///
/// Two things about it are deliberately kept distinct. It has been **verified as the instruction
/// libdispatch reaches**, but it has still **never been observed in a retrace trace** — no run has
/// got far enough to execute it. And `dispatch_semaphore_signal`'s FAST path issues no trap at all
/// (`ldaddl` on `sem+0x30`, §3c), so a worker signalling a semaphore nobody is waiting on produces
/// no landmark: the park/wake seam must not assume a signal trap always appears. Return `0`.
pub const MACH_SEMAPHORE_SIGNAL: u64 = (-33i64) as u64;

/// The mach semaphore **timed wait** trap, `-38` (M52 §3d): `semaphore_timedwait(s, {sec, nsec})`,
/// which Rust's `mpsc::recv_timeout` and libdispatch's `dispatch_semaphore_wait` with a deadline
/// reach. Box-answered like `-36`, with a deadline on the synthetic clock; it has no `arg_kinds`
/// row, so a misplaced arm is a wall, never a forward (C1).
pub const MACH_SEMAPHORE_TIMEDWAIT: u64 = (-38i64) as u64;

/// `swtch_pri`, mach trap `-59` (M52 §3e): `sched_yield`, `pthread_yield_np` and Rust's
/// `thread::yield_now` (t0 M6). Box-answered, no `arg_kinds` row (C1); returns 0 for any priority.
pub const MACH_SWTCH_PRI: u64 = (-59i64) as u64;
/// `thread_switch`, mach trap `-61` (M52 §3e): `thread_switch(port, option, time)`.
pub const MACH_THREAD_SWITCH: u64 = (-61i64) as u64;
/// `mach/thread_switch.h`'s options, the only three this SDK defines (t0 M6).
pub const SWITCH_OPTION_NONE: u64 = 0;
pub const SWITCH_OPTION_DEPRESS: u64 = 1;
pub const SWITCH_OPTION_WAIT: u64 = 2;

/// `mach_vm_reclaim_update_kernel_accounting_trap`, mach trap `-63` (M59; xnu-12377
/// `osfmk/kern/syscall_sw.c` slot 63, the SDK's `mach/mach_traps.h`): `(task, *bytes_reclaimed,
/// *next_deadline)`. Box-answered for the deferred-reclamation ring (`retrace-box`'s `reclaim.rs`); it has
/// no `arg_kinds` row, so a misplaced arm is a wall, never a forward (C1).
pub const MACH_VM_RECLAIM_ACCOUNTING: u64 = (-63i64) as u64;
/// What a kernel with no reclaim ring answers trap -63 (`KERN_NOT_FOUND`, `mach/kern_return.h`).
pub const KERN_NOT_FOUND: u64 = 56;
/// `KERN_INVALID_ARGUMENT`, `KERN_INVALID_TASK` and `KERN_MEMORY_ERROR` (`mach/kern_return.h`), as the
/// reclaim routines answer them (M59).
pub const KERN_INVALID_ARGUMENT: u64 = 4;
pub const KERN_INVALID_TASK: u64 = 16;
pub const KERN_MEMORY_ERROR: u64 = 10;
/// `err_vm_reclaim(6)`: a second ring for the same task (xnu-12377 `vm_reclaim.c`,
/// `VM_RECLAIM_RESOURCE_SHORTAGE`; measured as the host's answer in `mach_msg2_capture.txt`).
pub const VM_RECLAIM_RESOURCE_SHORTAGE: u64 = 0x2000_4006;

/// `kern_return_t` values the semaphore family answers (`mach/kern_return.h`).
pub const KERN_INVALID_NAME: u64 = 15;
pub const KERN_INVALID_VALUE: u64 = 18;
/// M55 §3h (t0 `p0/semsig`): what a handled signal ends a semaphore wait with.
pub const KERN_ABORTED: u64 = 14;
pub const KERN_TERMINATED: u64 = 37;
pub const KERN_OPERATION_TIMED_OUT: u64 = 49;

/// Mach traps the corpora dispatch (M33 census, `tests/census.rs`), keyed as the two's-complement
/// `u64` the trap carries. Numbers per xnu `osfmk/mach/syscall_sw.h` (xnu-12377.1.9) — the SDK
/// does not ship that header — cross-checked against retrace-core's private `MACH_VM_ALLOCATE`
/// (-10) / `_DEALLOCATE` (-12) / `_PROTECT` (-14) / `_MAP` (-15) / `MACH_TASK_SELF` (-28). They
/// exist so `arg_kinds` can match them by name: a cast is not a pattern (`(-10i64) as u64 => …`
/// does not compile).
pub const MACH_VM_ALLOCATE_TRAP: u64 = (-10i64) as u64;
pub const MACH_VM_DEALLOCATE_TRAP: u64 = (-12i64) as u64;
pub const MACH_VM_PROTECT_TRAP: u64 = (-14i64) as u64;
pub const MACH_VM_MAP_TRAP: u64 = (-15i64) as u64;
pub const MACH_PORT_DEALLOCATE_TRAP: u64 = (-18i64) as u64;
pub const MACH_PORT_MOD_REFS_TRAP: u64 = (-19i64) as u64;
pub const MACH_PORT_CONSTRUCT_TRAP: u64 = (-24i64) as u64;
pub const MACH_PORT_DESTRUCT_TRAP: u64 = (-25i64) as u64;
pub const MACH_REPLY_PORT_TRAP: u64 = (-26i64) as u64;
pub const MACH_THREAD_SELF_TRAP: u64 = (-27i64) as u64;
pub const MACH_TASK_SELF_TRAP: u64 = (-28i64) as u64;
pub const MACH_HOST_SELF_TRAP: u64 = (-29i64) as u64;
pub const MACH_THREAD_GET_SPECIAL_REPLY_PORT_TRAP: u64 = (-50i64) as u64;
pub const MACH_HOST_CREATE_MACH_VOUCHER_TRAP: u64 = (-70i64) as u64;
pub const MACH_TIMEBASE_INFO_TRAP: u64 = (-89i64) as u64;

/// Is `num` any of the seven mach semaphore traps? Task 1 §3a read the whole contiguous family off
/// libsystem_kernel's own stubs on this machine, so the bound is measured rather than assumed:
///
/// | selector | stub | | selector | stub |
/// |---|---|---|---|---|
/// | `-33` | `_semaphore_signal_trap` | | `-37` | `_semaphore_wait_signal_trap` |
/// | `-34` | `_semaphore_signal_all_trap` | | `-38` | `_semaphore_timedwait_trap` |
/// | `-35` | `_semaphore_signal_thread_trap` | | `-39` | `_semaphore_timedwait_signal_trap` |
/// | `-36` | `_semaphore_wait_trap` | | | |
///
/// The neighbours pin both ends: `-32` is `_mach_msg_overwrite_trap` and `-40` is not a semaphore
/// stub, so the family is exactly `-39..=-33`.
///
/// **The guard covers all seven, not just the two libdispatch's measured path uses** (fix round 1,
/// finding 5). Only `-36` has ever been observed in a retrace trace and only `-33` is known to be
/// reachable from `_dispatch_sema4_signal`, but every one of the other five would reach
/// `forward_and_diff` and block retrace's own process on a semaphore only the guest could signal —
/// the identical hazard, and a hang is expensive to diagnose precisely because it produces no
/// output to diagnose it with. Guarding by family costs nothing and makes the refusal name the
/// trap that got there.
pub fn is_mach_semaphore_trap(num: u64) -> bool {
    (-39..=-33).contains(&(num as i64))
}

/// `NSIG` from `sys/signal.h:76` — "counting 0; could be 33 (mask is 1-32)". Signal numbers run
/// 1..=31 in the table; index 0 is unused so indexing mirrors signal numbering.
pub const NSIG: usize = 32;
pub const SIGABRT: u64 = 6;
pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;
pub const SIG_BLOCK: u64 = 1;
pub const SIG_UNBLOCK: u64 = 2;
pub const SIG_SETMASK: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultAction {
    Terminate,
    Ignore,
}

/// The kernel's default disposition for `sig` when the guest has installed nothing.
///
/// An arch fact, not policy — which is why it lives here beside `ec_of` rather than in the box.
/// Record's raise arm and replay's mirror both consult THIS function, and that shared call is what
/// keeps them from drifting (symmetry rule 1).
pub fn default_action(sig: u64) -> DefaultAction {
    match sig {
        16 | 20 | 28 => DefaultAction::Ignore, // SIGURG, SIGCHLD, SIGWINCH
        _ => DefaultAction::Terminate,
    }
}

/// Every syscall M11 intercepts — serviced against the guest's `SigTable` or asserted, but in no
/// case forwarded. This is the single place the correctness invariant ("no signal syscall is ever
/// issued in retrace's process") is expressed, so the record loop can assert it rather than restate
/// it. `getpid`(20) is deliberately absent: it keeps forwarding, and the raise arm's self-pid check
/// depends on that.
pub fn is_signal_syscall(num: u64) -> bool {
    matches!(
        num,
        SYS_KILL
            | SYS_SIGACTION
            | SYS_SIGPROCMASK
            | SYS_SIGPENDING
            | SYS_SIGALTSTACK
            | SYS_SIGSUSPEND
            | SYS_SIGSUSPEND_NOCANCEL
            | SYS_SIGRETURN
            | SYS_PTHREAD_KILL
            | SYS_PTHREAD_SIGMASK
            | SYS_SIGWAIT
            | SYS_TERMINATE_WITH_PAYLOAD
            | SYS_ABORT_WITH_PAYLOAD
    )
}

/// M54 t2: `POSIX_SPAWN_SETEXEC` in `psa_flags`: the spawn replaces the calling image instead of
/// starting a child (measured, t0 §M3).
pub const POSIX_SPAWN_SETEXEC: u16 = 0x0040;

/// M54 t2: whether a `posix_spawn`'s attributes ask for exec-in-place. `desc_flags` is the
/// `psa_flags` the descriptor's `attrp` points at, or `None` for a NULL descriptor or a NULL
/// `attrp`, which has no flags and so starts a child.
pub fn spawn_is_setexec(desc_flags: Option<u16>) -> bool {
    desc_flags.is_some_and(|f| f & POSIX_SPAWN_SETEXEC != 0)
}

/// M54 t4: the `psa_flags` bits a SETEXEC spawn accepts (t0 §M3, SDK `spawn.h`).
/// M63: a child spawn (never exec in place) accepts it; `psa_pgroup` carries the group.
pub const POSIX_SPAWN_SETPGROUP: u16 = 0x0002;
pub const POSIX_SPAWN_SETSIGDEF: u16 = 0x0004;
pub const POSIX_SPAWN_SETSIGMASK: u16 = 0x0008;
pub const POSIX_SPAWN_CLOEXEC_DEFAULT: u16 = 0x4000;
/// `cpu_type_t` "any", the cputype `posix_spawnattr_setbinpref_np` takes for no preference.
pub const CPU_TYPE_ANY: u32 = u32::MAX;

/// M54 t4: the name of one `psa_flags` bit that retrace refuses (every one runs natively under SETEXEC,
/// so these are model gaps, never a claim about macOS), or `None` for a bit that is accepted.
pub fn spawn_refused_flag_name(bit: u16) -> Option<String> {
    Some(match bit {
        0x0001 => "POSIX_SPAWN_RESETIDS".to_string(),
        0x0002 => "POSIX_SPAWN_SETPGROUP".to_string(),
        0x0010 => "POSIX_SPAWN_SETSCHEDPARAM".to_string(),
        0x0020 => "POSIX_SPAWN_SETSCHEDULER".to_string(),
        0x0080 => "POSIX_SPAWN_START_SUSPENDED".to_string(),
        0x0100 => "_POSIX_SPAWN_DISABLE_ASLR".to_string(),
        0x0400 => "POSIX_SPAWN_SETSID".to_string(),
        POSIX_SPAWN_SETEXEC | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_CLOEXEC_DEFAULT => return None,
        b => format!("flag {b:#x}"),
    })
}

/// M54 t4 (C5): what a pending signal does when exec lets it through at the new image's start, by the
/// signal's DEFAULT action. `default_action` is the one table the box has; it knows three ignored signals,
/// so the stop signals and the default-ignored SIGCONT, SIGIO and SIGINFO are classed here, over it,
/// rather than in a second table of defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecRelease { Ignore, Stop, Terminate }

pub fn exec_release_class(sig: u64) -> ExecRelease {
    match sig {
        17 | 18 | 21 | 22 => ExecRelease::Stop,          // SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU
        19 | 23 | 29 => ExecRelease::Ignore,             // SIGCONT, SIGIO, SIGINFO
        s => match default_action(s) { DefaultAction::Ignore => ExecRelease::Ignore, DefaultAction::Terminate => ExecRelease::Terminate },
    }
}

/// M47 §3e: `fork` (2) is REFUSED, never forwarded, with `EAGAIN` (35), the errno `fork(2)`
/// documents for a process limit reached, so the guest takes a failure path libc and its callers
/// already have (R2): libc's `fork` calls `cerror`, then its parent handlers, and returns −1
/// (the M47 probe's fork-disasm.txt). Fidelity, not continuity: before M47 a fork never returned,
/// because its prepare handler's `mach_ports_register` (3403) stopped the recorder first. `vfork`
/// (66) and the other process-creation calls have no row. `Some` doubles as the predicate the record
/// arm, the replay mirror and the generic arm's assert share.
pub fn fork_refusal_errno(num: u64) -> Option<u64> {
    match num { SYS_FORK => Some(35), _ => None }
}

// ---- M45-kqinit: libdispatch's workqueue-kqueue initialisation ------------------------------------
// Flag and filter values from the macOS 26 SDK's `sys/event.h`, which tests/kqinit.rs re-reads at
// test time. The exception is `KEVENT_FLAG_WORKQ`, which the SDK does not ship: it is xnu's
// `bsd/sys/event_private.h:141`, and the same test asserts the SDK still lacks it.
/// `EVFILT_USER` (`sys/event.h:77`), as the `i16` a `kevent_qos_s` carries.
pub const EVFILT_USER: i16 = -10;
/// `EV_ADD` (`sys/event.h:136`).
pub const EV_ADD: u16 = 0x0001;
/// `EV_ENABLE` (`sys/event.h:138`). Not in the measured shape; `kqinit_dyn`'s refusal mode adds it.
pub const EV_ENABLE: u16 = 0x0004;
/// `EV_CLEAR` (`sys/event.h:143`).
pub const EV_CLEAR: u16 = 0x0020;
/// `KEVENT_FLAG_IMMEDIATE` (`sys/event.h:132`): poll, never block.
pub const KEVENT_FLAG_IMMEDIATE: u32 = 0x1;
/// `KEVENT_FLAG_WORKQ` (xnu `bsd/sys/event_private.h:141`): "interact with the default workq kq".
pub const KEVENT_FLAG_WORKQ: u32 = 0x20;
/// `sizeof(struct kevent_qos_s)` (xnu `event_private.h:115-125`). The struct has no padding.
pub const KEVENT_QOS_SIZE: usize = 72;

/// `struct kevent_qos_s` (xnu `bsd/sys/event_private.h:115-125`), little-endian. Offsets: `ident`
/// 0, `filter` 8, `flags` 10, `qos` 12, `udata` 16, `fflags` 24, `xflags` 28, `data` 32, `ext` 40.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeventQos {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub qos: i32,
    pub udata: u64,
    pub fflags: u32,
    pub xflags: u32,
    pub data: i64,
    pub ext: [u64; 4],
}

impl KeventQos {
    pub fn from_bytes(b: &[u8; KEVENT_QOS_SIZE]) -> KeventQos {
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        KeventQos {
            ident: u64_at(0),
            filter: u16_at(8) as i16,
            flags: u16_at(10),
            qos: u32_at(12) as i32,
            udata: u64_at(16),
            fflags: u32_at(24),
            xflags: u32_at(28),
            data: u64_at(32) as i64,
            ext: [u64_at(40), u64_at(48), u64_at(56), u64_at(64)],
        }
    }

    pub fn to_bytes(&self) -> [u8; KEVENT_QOS_SIZE] {
        let mut b = [0u8; KEVENT_QOS_SIZE];
        b[0..8].copy_from_slice(&self.ident.to_le_bytes());
        b[8..10].copy_from_slice(&self.filter.to_le_bytes());
        b[10..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.qos.to_le_bytes());
        b[16..24].copy_from_slice(&self.udata.to_le_bytes());
        b[24..28].copy_from_slice(&self.fflags.to_le_bytes());
        b[28..32].copy_from_slice(&self.xflags.to_le_bytes());
        b[32..40].copy_from_slice(&self.data.to_le_bytes());
        for (i, e) in self.ext.iter().enumerate() {
            b[40 + 8 * i..48 + 8 * i].copy_from_slice(&e.to_le_bytes());
        }
        b
    }

    /// Every field as `(name, bits)` in layout order, a signed field as its two's-complement bits
    /// at its own width, so a refusal prints `filter` as `0xfff6`, never a sign-extended `u64`.
    pub fn fields(&self) -> [(&'static str, u64); 12] {
        [
            ("ident", self.ident),
            ("filter", u64::from(self.filter as u16)),
            ("flags", u64::from(self.flags)),
            ("qos", u64::from(self.qos as u32)),
            ("udata", self.udata),
            ("fflags", u64::from(self.fflags)),
            ("xflags", u64::from(self.xflags)),
            ("data", self.data as u64),
            ("ext[0]", self.ext[0]),
            ("ext[1]", self.ext[1]),
            ("ext[2]", self.ext[2]),
            ("ext[3]", self.ext[3]),
        ]
    }
}

/// `sizeof(struct kevent)` (SDK `sys/event.h`, LP64): the 32-byte record `kevent(2)` reads and
/// writes, unlike `kevent_qos`'s 72. The struct has no padding.
pub const KEVENT_SIZE: usize = 32;

/// `struct kevent` (SDK `sys/event.h`), little-endian, the record the plain `kevent` (363) takes in
/// its change list and returns in its event list (M48 §3b). Offsets: `ident` 0, `filter` 8, `flags`
/// 10, `fflags` 12, `data` 16, `udata` 24.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kevent {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
}

impl Kevent {
    pub fn from_bytes(b: &[u8; KEVENT_SIZE]) -> Kevent {
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        Kevent {
            ident: u64_at(0),
            filter: u16_at(8) as i16,
            flags: u16_at(10),
            fflags: u32_at(12),
            data: u64_at(16) as i64,
            udata: u64_at(24),
        }
    }

    pub fn to_bytes(&self) -> [u8; KEVENT_SIZE] {
        let mut b = [0u8; KEVENT_SIZE];
        b[0..8].copy_from_slice(&self.ident.to_le_bytes());
        b[8..10].copy_from_slice(&self.filter.to_le_bytes());
        b[10..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.fflags.to_le_bytes());
        b[16..24].copy_from_slice(&self.data.to_le_bytes());
        b[24..32].copy_from_slice(&self.udata.to_le_bytes());
        b
    }
}

/// The one entry M45 models: libdispatch's `_dispatch_kq_init` (`event_kevent.c:689-699`).
/// `ident`, `filter`, `flags`, `qos` and `udata` were measured by M44 t0 M1, and the other seven
/// fields (all zero) by M45 t0 M1.
pub const KQINIT: KeventQos = KeventQos {
    ident: 1,
    filter: EVFILT_USER,
    flags: EV_ADD | EV_CLEAR,
    qos: 0x0200_0000, // _PTHREAD_PRIORITY_EVENT_MANAGER_FLAG
    udata: !0x7,      // DISPATCH_WLH_MANAGER
    fflags: 0,
    xflags: 0,
    data: 0,
    ext: [0; 4],
};

/// Is this `kevent_qos` call the measured init? `Ok` iff every argument the kernel reads, and all
/// 72 bytes of the one change-list entry, equal the measurement (M45 §2a). Otherwise `Err` names
/// the first difference: the register or field, what it is, and what was measured.
///
/// `int` and `unsigned int` parameters are compared on the 32 bits the kernel reads (R2; the M38
/// `AT_FDCWD` lesson), and pointers whole. `x1`, the change list's address, is where the entry is
/// rather than what it is, and is not compared: the caller reads the entry through it and passes
/// the bytes. A short `entry` means the change list did not fully translate.
pub fn kqinit_shape(args: [u64; 8], entry: &[u8]) -> Result<(), String> {
    const LOW: u64 = 0xffff_ffff;
    let checks: [(usize, &str, u64, u64); 7] = [
        (0, "kq, as int", 0xffff_ffff, args[0] & LOW),
        (2, "nchanges, as int", 1, args[2] & LOW),
        (3, "eventlist", 0, args[3]),
        (4, "nevents, as int", 0, args[4] & LOW),
        (5, "data_out", 0, args[5]),
        (6, "data_available", 0, args[6]),
        (7, "flags, as unsigned int", u64::from(KEVENT_FLAG_WORKQ | KEVENT_FLAG_IMMEDIATE), args[7] & LOW),
    ];
    for (i, name, want, got) in checks {
        if got != want {
            return Err(format!("x{i} ({name}) is {got:#x}, measured {want:#x}"));
        }
    }
    let Ok(bytes) = <&[u8; KEVENT_QOS_SIZE]>::try_from(entry) else {
        return Err(format!("the change list's entry read {} of {KEVENT_QOS_SIZE} bytes: it does not \
                            fully translate", entry.len()));
    };
    for ((name, got), (_, want)) in KeventQos::from_bytes(bytes).fields().into_iter().zip(KQINIT.fields()) {
        if got != want {
            return Err(format!("changelist[0].{name} is {got:#x}, measured {want:#x}"));
        }
    }
    Ok(())
}

// ---- M46-gcdtimers: libdispatch's event manager and its timers ----------------------------------
// Values from the macOS 26 SDK's `sys/event.h`, which tests/gcdshapes.rs re-reads at test time,
// except where a comment cites xnu or libpthread: those are private and absent from the SDK.
/// `EVFILT_TIMER` (`sys/event.h:74`).
pub const EVFILT_TIMER: i16 = -7;
/// `EVFILT_MEMORYSTATUS` (xnu `bsd/sys/event_private.h:81`; the SDK does not ship it).
pub const EVFILT_MEMORYSTATUS: i16 = -14;
/// `EV_DELETE` (`sys/event.h:137`).
pub const EV_DELETE: u16 = 0x0002;
/// `EV_ONESHOT` (`sys/event.h:142`).
pub const EV_ONESHOT: u16 = 0x0010;
/// `EV_DISPATCH` (`sys/event.h:149`).
pub const EV_DISPATCH: u16 = 0x0080;
/// `EV_UDATA_SPECIFIC` (`sys/event.h:150`).
pub const EV_UDATA_SPECIFIC: u16 = 0x0100;
/// `NOTE_TRIGGER` (`sys/event.h:204`): fire an `EVFILT_USER` knote.
pub const NOTE_TRIGGER: u32 = 0x0100_0000;
/// The timer fflags (`sys/event.h:304-318`).
pub const NOTE_NSECONDS: u32 = 0x04;
pub const NOTE_ABSOLUTE: u32 = 0x08;
pub const NOTE_LEEWAY: u32 = 0x10;
pub const NOTE_CRITICAL: u32 = 0x20;
pub const NOTE_BACKGROUND: u32 = 0x40;
pub const NOTE_MACH_CONTINUOUS_TIME: u32 = 0x80;
pub const NOTE_MACHTIME: u32 = 0x100;
/// `KEVENT_FLAG_ERROR_EVENTS` (`sys/event.h:133`): copy out change errors only.
pub const KEVENT_FLAG_ERROR_EVENTS: u32 = 0x2;
/// `_PTHREAD_PRIORITY_EVENT_MANAGER_FLAG`: the `qos` of every knote in the manager's bucket (the
/// value `KQINIT` carries).
pub const EVENT_MANAGER_QOS: i32 = 0x0200_0000;

/// `WQOPS_THREAD_KEVENT_RETURN` (xnu `bsd/pthread/workqueue_syscalls.h`): a kevent worker handing
/// its change list back (libpthread `pthread.c:2581-2635`). Emulated by
/// `Box_::try_workq_kernreturn`, and only from the bound event manager.
pub const WQOPS_THREAD_KEVENT_RETURN: u64 = 0x40;
/// The flags word a workqueue thread's entry receives in `x4` (xnu `workqueue_syscalls.h:51-66`).
pub const WQ_FLAG_THREAD_PRIO_QOS: u32 = 0x0000_4000;
pub const WQ_FLAG_THREAD_REUSE: u32 = 0x0002_0000;
pub const WQ_FLAG_THREAD_NEWSPI: u32 = 0x0004_0000;
pub const WQ_FLAG_THREAD_KEVENT: u32 = 0x0008_0000;
pub const WQ_FLAG_THREAD_EVENT_MANAGER: u32 = 0x0010_0000;
pub const WQ_FLAG_THREAD_TSD_BASE_SET: u32 = 0x0020_0000;
/// `WQ_KEVENT_LIST_LEN` (libpthread `kern/kern_support.c`): the most events one kevent upcall
/// carries, laid out at `self − 16 × 72`.
pub const WQ_KEVENT_LIST_LEN: usize = 16;

/// The UPTIME timer fflags, indexed by libdispatch's timer index `tidx` (clock × 3 + QoS bucket,
/// with UPTIME = clock 0 and NORMAL/CRITICAL/BACKGROUND = 0/1/2; libdispatch
/// `event_internal.h:681-695`, the fflags table `event_kevent.c:49-75`; t0 M3). UPTIME is the only
/// clock M46 models.
pub const UPTIME_TIMER_FFLAGS: [u32; 3] = [
    NOTE_MACHTIME | NOTE_ABSOLUTE | NOTE_LEEWAY,
    NOTE_MACHTIME | NOTE_ABSOLUTE | NOTE_LEEWAY | NOTE_CRITICAL,
    NOTE_MACHTIME | NOTE_ABSOLUTE | NOTE_LEEWAY | NOTE_BACKGROUND,
];
/// `DISPATCH_KEVENT_TIMEOUT_IDENT_MASK` (libdispatch `event_kevent.c:2488`): a timer knote's
/// ident is this, ORed with its `tidx`.
pub const TIMER_IDENT_BASE: u64 = 0xffff_ffff_ffff_ff00;

/// libdispatch's memory-pressure registration (`_dispatch_memorypressure_init`, M46 §2a), measured
/// by M45's walk. `udata` is a heap pointer that varies per run: read, not compared (R1).
pub const MEMSTATUS_ADD: KeventQos = KeventQos {
    ident: 0,
    filter: EVFILT_MEMORYSTATUS,
    flags: EV_ADD | EV_ENABLE | EV_DISPATCH | EV_UDATA_SPECIFIC, // 0x0185
    qos: EVENT_MANAGER_QOS,
    udata: 0,
    fflags: 0xf000_0037, // PRESSURE_NORMAL|WARN|CRITICAL, PROC_LIMIT_WARN|CRITICAL, MSL_STATUS
    xflags: 0,
    data: 0,
    ext: [0; 4],
};

/// The event manager's poke (`_dispatch_event_loop_poke`, libdispatch `event_kevent.c:1979-1988`):
/// a `NOTE_TRIGGER` touch of the init's `EVFILT_USER` knote. Every field is a constant and every
/// field is compared (t0 M3; the struct literal sets no `qos`).
pub const MANAGER_POKE: KeventQos = KeventQos {
    ident: 1,
    filter: EVFILT_USER,
    flags: 0,
    qos: 0,
    udata: !0x7, // DISPATCH_WLH_MANAGER
    fflags: NOTE_TRIGGER,
    xflags: 0,
    data: 0,
    ext: [0; 4],
};

/// One `kevent_qos` call the box models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeventShape {
    /// M45's `_dispatch_kq_init` (`KQINIT`).
    Init,
    /// `MEMSTATUS_ADD`, carrying the udata it registered.
    MemoryStatusAdd { udata: u64 },
    /// `MANAGER_POKE`.
    ManagerPoke,
}

/// One entry of a `KEVENT_RETURN` change list the box models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeEntry {
    /// Arm (or reprogram) an UPTIME timer for the absolute deadline `deadline`, in the guest's
    /// `mach_absolute_time` ticks.
    TimerAdd { ident: u64, deadline: u64, leeway: u64, udata: u64 },
    /// Disarm an armed timer.
    TimerDelete { ident: u64 },
}

/// The first field of `got` that differs from `want`, skipping those named in `read`, as
/// `"<field> is <got>, measured <want>"`.
fn first_difference(got: &KeventQos, want: &KeventQos, read: &[&str]) -> Result<(), String> {
    for ((name, g), (_, w)) in got.fields().into_iter().zip(want.fields()) {
        if !read.contains(&name) && g != w {
            return Err(format!("{name} is {g:#x}, measured {w:#x}"));
        }
    }
    Ok(())
}

/// Classify a `kevent_qos` call as one of the three shapes the box models (M46 §3b), or name the
/// first register or field that differs. `x7 = 0x21` is M45's init, judged by `kqinit_shape` so
/// its texts survive. `x7 = 0x23` is a registration from a thread with no deferred-items list: the
/// memory-pressure source or the manager poke, told apart by the entry's filter.
///
/// `int` arguments are compared on the 32 bits the kernel reads, and pointers whole (R2). `x1` and
/// `x3` locate the lists and are not compared (M45 R4). A short `entry` did not fully translate.
pub fn kevent_qos_shape(args: [u64; 8], entry: &[u8]) -> Result<KeventShape, String> {
    const LOW: u64 = 0xffff_ffff;
    let init = u64::from(KEVENT_FLAG_WORKQ | KEVENT_FLAG_IMMEDIATE);
    let registration = u64::from(KEVENT_FLAG_WORKQ | KEVENT_FLAG_ERROR_EVENTS | KEVENT_FLAG_IMMEDIATE);
    let flags = args[7] & LOW;
    if flags == init {
        return kqinit_shape(args, entry).map(|()| KeventShape::Init);
    }
    if flags != registration {
        return Err(format!("x7 (flags, as unsigned int) is {flags:#x}, measured {init:#x} (the init) \
                            or {registration:#x} (a registration)"));
    }
    let checks: [(usize, &str, u64, u64); 5] = [
        (0, "kq, as int", 0xffff_ffff, args[0] & LOW),
        (2, "nchanges, as int", 1, args[2] & LOW),
        (4, "nevents, as int", WQ_KEVENT_LIST_LEN as u64, args[4] & LOW),
        (5, "data_out", 0, args[5]),
        (6, "data_available", 0, args[6]),
    ];
    for (i, name, want, got) in checks {
        if got != want {
            return Err(format!("x{i} ({name}) is {got:#x}, measured {want:#x}"));
        }
    }
    let Ok(bytes) = <&[u8; KEVENT_QOS_SIZE]>::try_from(entry) else {
        return Err(format!("the change list's entry read {} of {KEVENT_QOS_SIZE} bytes: it does not \
                            fully translate", entry.len()));
    };
    let e = KeventQos::from_bytes(bytes);
    match e.filter {
        EVFILT_MEMORYSTATUS => first_difference(&e, &MEMSTATUS_ADD, &["udata"])
            .map(|()| KeventShape::MemoryStatusAdd { udata: e.udata }),
        EVFILT_USER => first_difference(&e, &MANAGER_POKE, &[]).map(|()| KeventShape::ManagerPoke),
        other => Err(format!("filter is {:#x}, measured {:#x} (EVFILT_MEMORYSTATUS) or {:#x} \
                              (EVFILT_USER); an immediate timer or any other registration is not \
                              modelled",
                             other as u16, EVFILT_MEMORYSTATUS as u16, EVFILT_USER as u16)),
    }
    .map_err(|why| format!("changelist[0].{why}"))
}

/// Classify one 72-byte `KEVENT_RETURN` change entry (M46 §3b): an UPTIME timer arm or disarm, or
/// `Err` naming the first field that differs. `filter`, `flags` and `fflags` are judged first, so a
/// MONOTONIC or WALL timer is refused by the fflags that name its clock, not by its ident. The
/// deadline (`data`), the leeway (`ext[1]`) and `udata` vary per call and are read (R1).
pub fn kevent_return_change(entry: &[u8; KEVENT_QOS_SIZE]) -> Result<ChangeEntry, String> {
    let e = KeventQos::from_bytes(entry);
    if e.filter != EVFILT_TIMER {
        return Err(format!("filter is {:#x}, measured {:#x} (EVFILT_TIMER): the manager's only \
                            measured change is a timer", e.filter as u16, EVFILT_TIMER as u16));
    }
    let arm = EV_ADD | EV_ENABLE | EV_ONESHOT;
    let disarm = EV_DELETE | EV_ONESHOT;
    if e.flags != arm && e.flags != disarm {
        return Err(format!("flags is {:#x}, measured {arm:#x} (an arm) or {disarm:#x} (a disarm)", e.flags));
    }
    let Some(tidx) = UPTIME_TIMER_FFLAGS.iter().position(|&f| f == e.fflags) else {
        let uptime = UPTIME_TIMER_FFLAGS.map(|f| format!("{f:#x}")).join(", ");
        return Err(format!("fflags is {:#x}, measured one of {uptime} (the UPTIME clock); MONOTONIC and \
                            WALL timers are not modelled", e.fflags));
    };
    // `flags` and `fflags` copy `e`'s own values, and `filter` was already checked, so those three
    // comparisons cannot fail: the checks above validate them. What `first_difference` actually
    // validates is `ident` (against the `tidx` the fflags named), `qos`, `xflags`, `ext[0]`,
    // `ext[2]` and `ext[3]`.
    let want = KeventQos {
        ident: TIMER_IDENT_BASE | tidx as u64,
        filter: EVFILT_TIMER,
        flags: e.flags,
        qos: EVENT_MANAGER_QOS,
        udata: 0,
        fflags: e.fflags,
        xflags: 0,
        data: 0,
        ext: [0; 4],
    };
    first_difference(&e, &want, &["udata", "data", "ext[1]"])?;
    Ok(if e.flags == arm {
        ChangeEntry::TimerAdd { ident: e.ident, deadline: e.data as u64, leeway: e.ext[1], udata: e.udata }
    } else {
        ChangeEntry::TimerDelete { ident: e.ident }
    })
}

/// The event a fired timer knote delivers (xnu `kern_event.c:1822-1905`, `:4427`; spec §2c; t0 M2):
/// the registered flags plus `EV_CLEAR` (`0x35`), `data` 1 (one expiration), `ext[1]` the leeway.
pub fn timer_fired_event(ident: u64, leeway: u64, udata: u64) -> KeventQos {
    KeventQos {
        ident,
        filter: EVFILT_TIMER,
        flags: EV_ADD | EV_ENABLE | EV_ONESHOT | EV_CLEAR,
        qos: EVENT_MANAGER_QOS,
        udata,
        fflags: 0,
        xflags: 0,
        data: 1,
        ext: [0, leeway, 0, 0],
    }
}

/// The event the triggered `EVFILT_USER` knote delivers (xnu `kern_event.c:1972-1986`; t0 M2).
/// libdispatch ignores its content (`event_kevent.c:576-579`): its job is to bring the manager up.
pub const USER_WAKE_EVENT: KeventQos = KeventQos {
    ident: 1,
    filter: EVFILT_USER,
    flags: EV_ADD | EV_CLEAR,
    qos: EVENT_MANAGER_QOS,
    udata: !0x7,
    fflags: 0,
    xflags: 0,
    data: 0,
    ext: [0; 4],
};

// ---- M47-gitwrite: madvise, __mac_syscall and fork, modelled ---------------------------------------
// Values from the macOS 26 SDK's `sys/mman.h`, `sys/syscall.h` and `sys/errno.h`, which
// tests/gitshapes.rs re-reads at test time.
/// `madvise` (SDK `SYS_madvise 75`). Modelled by advice since M47, never forwarded.
pub const SYS_MADVISE: u64 = 75;
/// `fork` (SDK `SYS_fork 2`). Refused since M47, never forwarded (`fork_refusal_errno`).
pub const SYS_FORK: u64 = 2;
/// M63: `wait4`, forwarded for any pid (the recorder has no children but the guest's).
pub const SYS_WAIT4: u64 = 7;
pub const SYS_WAIT4_NOCANCEL: u64 = 400;
/// `MADV_FREE_REUSABLE` (`sys/mman.h:217`): libmalloc marks a freed span reusable.
pub const MADV_FREE_REUSABLE: u32 = 7;
/// `MADV_FREE_REUSE` (`sys/mman.h:218`): libmalloc takes a reusable span back.
pub const MADV_FREE_REUSE: u32 = 8;
/// `MADV_ZERO` (`sys/mman.h:221`): "zero pages without faulting in additional pages" — libmalloc
/// zeroing a span in place (git `commit`, the probe's g33).
pub const MADV_ZERO: u32 = 11;

/// What a modelled `madvise` advice does to guest memory (M47 §3c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MadviseEffect {
    /// Nothing. Kernel-faithful for these values: a kernel may keep a reusable or freed page's
    /// contents indefinitely, and native reclamation depends on memory pressure, so no guest can
    /// depend on it. A deterministic "never reclaims" is one legal kernel.
    NoOp,
    /// Every resident page of the range reads as zero afterwards. A page never touched already
    /// reads as zero, which is why `MADV_ZERO` need not fault one in.
    Zero,
}

/// The effect of `madvise` advice `advice`, the `int behav` the kernel reads (the caller passes the
/// register's low 32 bits). The accepted set is EXACTLY t0 M1(a)'s census (M47 §3c); every other
/// value is refused by value, naming it, because a guessed effect is either a lie about memory or a
/// forward onto retrace's own backing.
pub fn madvise_effect(advice: u32) -> Result<MadviseEffect, String> {
    match advice {
        MADV_FREE_REUSABLE | MADV_FREE_REUSE => Ok(MadviseEffect::NoOp),
        MADV_ZERO => Ok(MadviseEffect::Zero),
        _ => Err(wall(WallCategory::Memory, format!(
            "unmeasured madvise advice {advice}. Modelled: \
             FREE_REUSABLE (7) and FREE_REUSE (8) as no-ops and ZERO (11) as a zero-fill"))),
    }
}

/// `__mac_syscall` (SDK `SYS___mac_syscall 381`). Modelled per `(policy, call)` since M47, never
/// forwarded; `MAC_SYSCALL_MAGIC` (0x8000_0000) is dyld's inline spelling, serviced separately.
pub const SYS_MAC_SYSCALL: u64 = 381;
/// `MAC_MAX_POLICY_NAME` (xnu `security/mac.h`): the buffer `__mac_syscall` `copyinstr`s the policy
/// name into, NUL included (security/mac_base.c `__mac_syscall`).
pub const MAC_MAX_POLICY_NAME: usize = 32;
/// AMFI's dyld-policy call: `arg` is `{u64 inFlags; u64 *outFlags}`, and AMFI writes `*outFlags`
/// (the M47 probe's amfi-disasm.txt). Two measured callers issue it with that same struct: dyld's
/// `amfi_check_dyld_policy_self`, and a libsystem_trace caller in six Apple binaries (t0 M2(a)).
pub const AMFI_DYLD_POLICY_SELF: u32 = 0x5a;
/// Sandbox's call 2, a sandbox check, issued by dyld's `sandbox_check_common` and libsystem_sandbox's
/// `rootless_check_trusted_internal`. Its struct holds guest pointers at +0 and +16; the operation
/// name is at `*(arg + 16)` (the M47 probe's sandbox-call2.txt).
pub const SANDBOX_CHECK: u32 = 2;
/// M47's own cap on a Sandbox operation name, NUL included: four times the longest measured one
/// (`file-write-data`, 15 bytes). A longer name is refused, not truncated.
pub const SANDBOX_OPERATION_MAX: usize = 64;
/// Sandbox's call 4, issued by libsystem_sandbox's `sandbox_container_path_for_pid`: `arg` is
/// `{u64 pid; u64 0; char *buf; u64 len}`, and the policy writes the container's path through the
/// nested `buf` (M47 t0, after H7: the xcrun trio's six calls, h7-call4.txt).
pub const SANDBOX_CONTAINER_PATH: u32 = 4;
/// `ENOTSUP` (SDK `sys/errno.h`): Sandbox call 4's answer for a process with no container (t0, H7).
pub const ENOTSUP: u64 = 45;

/// Quarantine's `getinfo_fd`: `arg` is `{i64 fd; u64 *lenp; char *buf}`; the kernel writes the file's
/// quarantine label to `buf` and its length to `*lenp` (M64, libquarantine's wrapper). Issued by
/// `copyfile` when it copies onto an existing file, as `std::fs::copy` does.
pub const QUARANTINE_GETINFO_FD: u32 = 0x52;
/// Quarantine's `setinfo_fd`: `arg` is `{i64 fd; u64 len; const char *buf}`, read-only to the caller;
/// it sets the file's quarantine label (M64).
pub const QUARANTINE_SETINFO_FD: u32 = 0x53;
/// M64's cap on a Quarantine label buffer: every measured caller passes 0x180.
pub const QUARANTINE_BUF_MAX: u64 = 64 << 10;

/// A modelled `__mac_syscall` (M47 §3d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacCall {
    /// `("AMFI", 0x5a)`: answered by the host, about retrace's own process (R4). Both measured
    /// callers, dyld's `amfi_check_dyld_policy_self` and libsystem_trace's, pass the same struct.
    AmfiDyldPolicy,
    /// `("Sandbox", 2)`: answered with the errno a forwarded call returned.
    SandboxCheck,
    /// `("Sandbox", 4)`: answered ENOTSUP (45) with no write, which is what a forwarded call returned and
    /// what native returns for an unsandboxed process.
    SandboxContainerPath,
    /// `("Quarantine", 0x52)`: read a descriptor's quarantine label, answered by the host (M64).
    QuarantineGetinfoFd,
    /// `("Quarantine", 0x53)`: write a descriptor's quarantine label, answered by the host (M64).
    QuarantineSetinfoFd,
}

/// Classify `__mac_syscall(policy, call, …)`. `call` is the `int` the kernel reads (the caller
/// passes the register's low 32 bits). Exactly the five measured pairs are modelled; every other is
/// refused, naming both, because its struct may carry a pointer the policy writes through.
pub fn mac_syscall_model(policy: &[u8], call: u32) -> Result<MacCall, String> {
    match (policy, call) {
        (b"AMFI", AMFI_DYLD_POLICY_SELF) => Ok(MacCall::AmfiDyldPolicy),
        (b"Sandbox", SANDBOX_CHECK) => Ok(MacCall::SandboxCheck),
        (b"Sandbox", SANDBOX_CONTAINER_PATH) => Ok(MacCall::SandboxContainerPath),
        (b"Quarantine", QUARANTINE_GETINFO_FD) => Ok(MacCall::QuarantineGetinfoFd),
        (b"Quarantine", QUARANTINE_SETINFO_FD) => Ok(MacCall::QuarantineSetinfoFd),
        _ => Err(wall(WallCategory::Syscalls, format!(
            "unmodelled __mac_syscall policy {:?} call {call:#x}. Modelled: (\"AMFI\", 0x5a), \
             (\"Sandbox\", 0x2), (\"Sandbox\", 0x4), (\"Quarantine\", 0x52) and (\"Quarantine\", 0x53). A policy's argument struct may carry \
             pointers the policy writes through, so it is never forwarded (ArgKind::NestedDest); \
             measure this one's struct and its native answer before modelling it", String::from_utf8_lossy(policy)))),
    }
}

/// R7: Sandbox call 2's answer is the errno the pre-M47 forward returned, which the corpus passes
/// with. It is keyed by the operation name at `*(arg + 16)`, the one field that tells the two
/// measured callers apart (the M47 probe's sandbox-call2.txt; t0 M2(a) re-measured it across the
/// corpus). The forward's errno was the host kernel's verdict on a struct whose nested guest
/// pointers it could not follow — continuity, not fidelity; t0 M2(b) has the native answers.
pub fn sandbox_check_continuity(operation: &[u8]) -> Result<u64, String> {
    match operation {
        b"syscall-unix" => Ok(14),
        b"file-write-data" => Ok(22),
        _ => Err(wall(WallCategory::Syscalls, format!(
            "a Sandbox check for {:?}: retrace answers only \"syscall-unix\" and \
             \"file-write-data\"", String::from_utf8_lossy(operation)))),
    }
}

// ---- M48-node: kqueues, psynch condition variables and libuv's stdout setsockopt --------------------
// The numbers are the macOS 26 SDK's `sys/syscall.h`, the flag values its `sys/event.h`, and
// `tests/nodeshapes.rs` re-reads both at test time. The psynch values are libpthread-539.100.4's
// (the guest's own version, M48 plan fact F1): `kern/synch_internal.h` and `kern/kern_internal.h`.

/// M53 §3c: the iovec calls, `readv` (120), `writev` (121), their `_nocancel` twins (411, 412) and
/// `preadv`, `pwritev` with theirs (540-543). Translated by `Box_::guest_iovec`, never forwarded as
/// the guest issued them: each `iov_base` is a guest address the host kernel would reject.
pub fn is_iovec(num: u64) -> bool {
    matches!(num, 120 | 121 | 411 | 412 | 540..=543)
}
/// M53 §3e: `poll` (230) and `_nocancel` (417), `select` (93, 407), `pselect` (394, 395). Emulated in the
/// box over guest pipes (`Box_::guest_poll`), never forwarded: the host kernel would poll its own
/// descriptors, and a wait would block the recorder. None has an `arg_kinds` row (C5).
pub const SYS_POLL: u64 = 230;
pub const SYS_POLL_NOCANCEL: u64 = 417;
pub const SYS_SELECT: u64 = 93;
pub const SYS_SELECT_NOCANCEL: u64 = 407;
pub const SYS_PSELECT: u64 = 394;
pub const SYS_PSELECT_NOCANCEL: u64 = 395;
pub fn is_poll_family(num: u64) -> bool {
    matches!(num, SYS_POLL | SYS_POLL_NOCANCEL | SYS_SELECT | SYS_SELECT_NOCANCEL | SYS_PSELECT | SYS_PSELECT_NOCANCEL)
}
/// M65: a call that can wait on a socket: `accept` and the read and write families `Box_::would_block` lists
/// (`read`, `readv`, `recvfrom`, `recvmsg`, `write`, `writev`, `sendto`, `sendmsg`, with their `_nocancel` twins).
pub fn is_socket_wait(num: u64) -> bool {
    matches!(num, SYS_ACCEPT | SYS_ACCEPT_NOCANCEL | SYS_READ | SYS_READ_NOCANCEL | SYS_RECVFROM | SYS_RECVFROM_NOCANCEL
        | 27 | 401 | SYS_WRITE | SYS_WRITE_NOCANCEL | SYS_SENDTO | 413 | 28 | 402)
        || matches!(num, 120 | 411 | 121 | 412)
}
/// The SDK's `poll.h` event bits (`POLLWRNORM` is `POLLOUT`).
pub const POLLIN: u16 = 0x0001;
pub const POLLPRI: u16 = 0x0002;
pub const POLLOUT: u16 = 0x0004;
pub const POLLERR: u16 = 0x0008;
pub const POLLHUP: u16 = 0x0010;
pub const POLLNVAL: u16 = 0x0020;
pub const POLLRDNORM: u16 = 0x0040;
pub const POLLRDBAND: u16 = 0x0080;
pub const POLLWRNORM: u16 = POLLOUT;
pub const POLLWRBAND: u16 = 0x0100;
/// `IOV_MAX` (`sys/syslimits.h`): the most entries one iovec call takes (t0 M3: 1024 is accepted, 1025 is EINVAL).
pub const IOV_MAX: u64 = 1024;

/// `kevent` (SDK `SYS_kevent 363`). Emulated since M48 (§3b), never forwarded: forwarded, it acts
/// on a kqueue retrace never created, and a filter that blocks would block the RECORDER. The
/// generic forward arm asserts it away, as it does `kevent_qos`.
pub const SYS_KEVENT: u64 = 363;
/// `setsockopt` (SDK `SYS_setsockopt 105`). Forwarded: libuv's `uv__stream_open` issues
/// `SO_OOBINLINE` on the inherited stdout pipe, which the host answers `ENOTSOCK` and libuv ignores.
pub const SYS_SETSOCKOPT: u64 = 105;
/// `psynch_mutexwait` (SDK `SYS_psynch_mutexwait 301`). Modelled for firstfit since M52 (§3f), never forwarded.
pub const SYS_PSYNCH_MUTEXWAIT: u64 = 301;
/// `psynch_mutexdrop` (SDK `SYS_psynch_mutexdrop 302`). Modelled for firstfit since M52 (§3f), never forwarded.
pub const SYS_PSYNCH_MUTEXDROP: u64 = 302;
/// `psynch_cvbroad` (SDK `SYS_psynch_cvbroad 303`). Modelled since M48 (§3e), never forwarded.
pub const SYS_PSYNCH_CVBROAD: u64 = 303;
/// `psynch_cvsignal` (SDK `SYS_psynch_cvsignal 304`). Modelled since M48 (§3e), never forwarded.
pub const SYS_PSYNCH_CVSIGNAL: u64 = 304;
/// `psynch_cvwait` (SDK `SYS_psynch_cvwait 305`). Modelled since M48 (§3e), never forwarded.
pub const SYS_PSYNCH_CVWAIT: u64 = 305;

/// Is `num` one of the SDK's `SYS_psynch_*` — 297 through 309 and 312, fourteen numbers? These are
/// the calls that must NEVER be forwarded: forwarded, a psynch call acts on the HOST's psynch state,
/// keyed by retrace's own addresses, and can block or wake the recorder. M48 models 303–305 (the
/// condition-variable calls), M52 301 and 302 (firstfit mutexes), and every other is refused by value; the record arm, the replay mirror and
/// the generic forward arm's assert all share this predicate, as `is_fcntl_dupfd` is shared.
pub fn is_psynch(num: u64) -> bool { matches!(num, 297..=309 | 312) }

/// `EVFILT_READ` (`sys/event.h:68`).
pub const EVFILT_READ: i16 = -1;
/// `EVFILT_WRITE` (`sys/event.h:69`).
pub const EVFILT_WRITE: i16 = -2;
/// `EV_RECEIPT` (`sys/event.h:144`): force immediate event output.
pub const EV_RECEIPT: u16 = 0x0040;
/// `EV_SYSFLAGS` (`sys/event.h:161`): reserved by the system; the kernel strips it from input flags.
pub const EV_SYSFLAGS: u16 = 0xF000;
/// `EV_EOF` (`sys/event.h:166`): EOF detected.
pub const EV_EOF: u16 = 0x8000;
/// `EV_ERROR` (`sys/event.h:167`): error, `data` contains the errno.
pub const EV_ERROR: u16 = 0x4000;
/// `NOTE_FFAND` (`sys/event.h:214`): `EVFILT_USER`'s "and fflags" operation.
pub const NOTE_FFAND: u32 = 0x4000_0000;
/// `NOTE_FFOR` (`sys/event.h:215`): "or fflags".
pub const NOTE_FFOR: u32 = 0x8000_0000;
/// `NOTE_FFCOPY` (`sys/event.h:216`): "copy fflags".
pub const NOTE_FFCOPY: u32 = 0xc000_0000;
/// `NOTE_FFCTRLMASK` (`sys/event.h:217`): the mask of the operation bits.
pub const NOTE_FFCTRLMASK: u32 = 0xc000_0000;
/// `NOTE_FFLAGSMASK` (`sys/event.h:218`): the mask of the user flags.
pub const NOTE_FFLAGSMASK: u32 = 0x00ff_ffff;

// The psynch sequence words are `uint32_t` in the kernel, so these are `u32`.
/// `PTHRW_COUNT_SHIFT` (libpthread-539.100.4 `kern/synch_internal.h:39`).
pub const PTHRW_COUNT_SHIFT: u32 = 8;
/// `PTHRW_INC` (`synch_internal.h:40`): one waiter's step in a sequence word.
pub const PTHRW_INC: u32 = 0x100;
/// `PTHRW_COUNT_MASK` (`synch_internal.h:42`): the count bits of a sequence word.
pub const PTHRW_COUNT_MASK: u32 = 0xffff_ff00;
/// `PTHRW_MAX_READERS` (`synch_internal.h:43`), which is `PTHRW_COUNT_MASK`.
pub const PTHRW_MAX_READERS: u32 = 0xffff_ff00;
/// `PTH_RWL_MTX_WAIT` (`synch_internal.h:51`): "in cvar in mutex wait".
pub const PTH_RWL_MTX_WAIT: u32 = 0x20;
/// `PTH_RWS_CV_CBIT` (`synch_internal.h:63`, `PTH_RWS_SBIT`): the kernel has cleared all CV info.
pub const PTH_RWS_CV_CBIT: u32 = 1;
/// `PTH_RWS_CV_PBIT` (`synch_internal.h:64`, `PTH_RWS_IBIT`): prepost/fake structs only, no waiters.
pub const PTH_RWS_CV_PBIT: u32 = 2;
/// `PTH_RWS_CV_MBIT` (`synch_internal.h:66`, `PTH_RWL_MBIT`): a prepost return from the kernel.
pub const PTH_RWS_CV_MBIT: u32 = 0x40;
/// `PTH_RWS_CV_BITSALL` (`synch_internal.h:65`): `CBIT | PBIT`.
pub const PTH_RWS_CV_BITSALL: u32 = 3;

// These two are ORed into a returned errno word, so they are `u64` like the errnos.
/// `ECVCLEARED` (libpthread-539.100.4 `kern/kern_internal.h:104`): a failed condvar call's "the
/// kernel cleared the condvar", returned beside the errno.
pub const ECVCLEARED: u64 = 0x100;
/// `ECVPREPOST` (`kern_internal.h:105`): a failed condvar call's "a prepost was consumed".
pub const ECVPREPOST: u64 = 0x200;

/// M48 §3f: `mmap`'s `MAP_JIT` flag (SDK `sys/mman.h`, `0x0800`): a region V8 writes code into and
/// executes, toggled per thread through `S3_6_C15_C1_5` (§2c). The box keeps every such range
/// (`retrace_box::jit`), and the anonymous-exec warning in `retrace-core` exempts it.
pub const MAP_JIT: u64 = 0x800;

/// M48 §3f: an EL0 access to `S3_6_C15_C1_5`, the SPRR register `pthread_jit_write_protect_np`
/// writes (`pthread-jit-disasm.txt`). HVF exposes neither direction, so both arrive as undefined
/// instructions (EC 0x00; §2d, §11b item 2). `rt` is raw: 31 is XZR in both directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SprrAccess {
    /// `mrs Xt, S3_6_C15_C1_5`.
    Read { rt: u32 },
    /// `msr S3_6_C15_C1_5, Xt`.
    Write { rt: u32 },
}

/// M48 §3f: decode `insn` as an access to `S3_6_C15_C1_5`, or None. The system-register class is
/// `1101010100 L 1 o0 op1 CRn CRm op2 Rt`; this register is op0 3 (`o0` 1), op1 6, CRn 15, CRm 1,
/// op2 5. `L` 1 is `mrs` (`0xd53ef1a0`) and `L` 0 is `msr` (`0xd51ef1a0`). Every other register and
/// every other instruction is None, so a neighbour keeps failing loud as `Stop::Other`.
pub fn decode_sprr_access(insn: u32) -> Option<SprrAccess> {
    let rt = insn & 0x1f;
    match insn & !0x1f {
        0xd53e_f1a0 => Some(SprrAccess::Read { rt }),
        0xd51e_f1a0 => Some(SprrAccess::Write { rt }),
        _ => None,
    }
}

// ---- M49-firstcontact: sleep ----------------------------------------------------------------------
// The numbers are the macOS 26 SDK's `sys/syscall.h`; `tests/sleepshapes.rs` re-reads them at test
// time. libc's `nanosleep` issues 334 (`sleep-report.md` §1); no measured sleep path issues 423.

/// `__semwait_signal` (SDK `SYS___semwait_signal 334`). Modelled since M49 (§3f) in its
/// relative-timeout shape, never forwarded: forwarded, it sleeps the RECORDER for real on a host
/// semaphore while the guest's synthetic clock stands still (R6). The generic forward arm asserts
/// it away, as it does `kevent` and every psynch number.
pub const SYS___SEMWAIT_SIGNAL: u64 = 334;
/// `__semwait_signal_nocancel` (SDK `SYS___semwait_signal_nocancel 423`). It shares 334's row
/// (the `_nocancel` rule, `tests/nocancel.rs`), and the box refuses it by value: no measured sleep
/// path issues it (M49 §2e).
pub const SYS___SEMWAIT_SIGNAL_NOCANCEL: u64 = 423;

/// Is `num` `__semwait_signal` or its `_nocancel` twin? The record arm, the replay mirror and the
/// generic forward arm's assert share this predicate, as they share `is_psynch`.
pub fn is_semwait(num: u64) -> bool { num == SYS___SEMWAIT_SIGNAL || num == SYS___SEMWAIT_SIGNAL_NOCANCEL }

// ---- M12-signal-delivery ---------------------------------------------------------------------
// Signal numbers and si_codes from sys/signal.h; SA_*/SS_* from the same header. Every value here
// was read out of the live SDK by spikes/sigabi.c, not from memory.
pub const SIGILL: u64 = 4;
pub const SIGTRAP: u64 = 5;
pub const SIGFPE: u64 = 8;
pub const SIGBUS: u64 = 10;
pub const SIGSEGV: u64 = 11;

pub const SEGV_MAPERR: u64 = 1;
pub const SEGV_ACCERR: u64 = 2;
pub const BUS_ADRALN: u64 = 1;
pub const BUS_ADRERR: u64 = 2;
pub const BUS_OBJERR: u64 = 3;
pub const ILL_ILLOPC: u64 = 1;
pub const ILL_ILLTRP: u64 = 2;
pub const TRAP_BRKPT: u64 = 1;
/// `si_code` a kernel-synthesized signal never has: it marks one raised by `kill`/`pthread_kill`
/// instead of a hardware trap. Not yet consumed by `signal_of_esr` (that function only ever sees a
/// fault ESR), but belongs beside its `SEGV_`/`BUS_`/`ILL_`/`TRAP_` siblings rather than being added
/// piecemeal later.
pub const SI_USER: u64 = 0x10001;

pub const SA_ONSTACK: u32 = 0x1;
pub const SA_RESTART: u32 = 0x2;
pub const SA_RESETHAND: u32 = 0x4;
pub const SA_NODEFER: u32 = 0x10;
pub const SA_SIGINFO: u32 = 0x40;

pub const SS_ONSTACK: u64 = 0x1;
pub const SS_DISABLE: u64 = 0x4;

/// The `infostyle` the kernel passes in `x1` on `sa_tramp` entry for an `SA_SIGINFO` handler.
/// Measured as `0x1e` by `spikes/sigtramp.c`; `UC_FLAVOR` is xnu's name for it.
pub const UC_FLAVOR: u64 = 30;

/// M51 §3g: the infostyle (`x1` on trampoline entry) for a handler installed without `SA_SIGINFO`,
/// as `signal()` installs it. Measured as `0x1` by `spikes/sigtramp.c`; `UC_TRAD` is xnu's name.
pub const UC_TRAD: u64 = 1;

/// Classify a guest fault into the `(signal, si_code)` a real kernel would deliver.
///
/// Pure: a function of the ESR alone. The DFSC (`ISS[5:0]`) separates the abort classes, and on
/// Darwin the split is not the Linux one. A translation fault ("nothing is mapped there") and an
/// access-flag fault are both `SIGSEGV`/`SEGV_ACCERR`. A permission fault (M13, measured by
/// `spikes/protnone.c`) is `SIGBUS`/`BUS_ADRALN`: Darwin's `ux_exception` maps
/// `KERN_PROTECTION_FAILURE` to `SIGBUS`, not `SIGSEGV`.
///
/// **The translation row is native's measured answer (M49 R1).** Until M49 it answered
/// `SEGV_MAPERR`, derived from the DFSC, and called the host's `SEGV_ACCERR` (`spikes/sigtramp.c`)
/// a one-off on a submap. M49 measured eight NULL, low, released and wild accesses natively
/// (`docs/sweep-evidence/2026-10-06-m49-static/faults-native.txt`), and every one delivers
/// `SEGV_ACCERR` (2). A guest that keys on `si_code` now sees what it sees natively.
pub fn signal_of_esr(esr: u64) -> (u64, u64) {
    let ec = (esr >> 26) & 0x3f;
    match ec {
        // Instruction / data abort from a lower EL: the guest touched something it could not.
        0x20 | 0x24 => match esr & 0x3f {
            0x04..=0x07 => (SIGSEGV, SEGV_ACCERR), // translation fault, levels 0..3: native's answer (M49 R1)
            0x08..=0x0b => (SIGSEGV, SEGV_ACCERR), // access-flag fault
            // M13, MEASURED (spikes/protnone.c): Darwin's ux_exception translates EXC_BAD_ACCESS by
            // code — KERN_INVALID_ADDRESS to SIGSEGV, and everything else, including
            // KERN_PROTECTION_FAILURE, to SIGBUS. libstd's install_main_guard comment says the same
            // of its own guard page. The previous SIGSEGV here was the Linux answer and had never
            // been reached by a running guest: every fault M6/M11/M12 recorded was a TRANSLATION
            // fault (0x04..0x07), whose row is unchanged and still SIGSEGV.
            0x0c..=0x0f => (SIGBUS, BUS_ADRALN),   // permission fault
            0x10..=0x13 => (SIGBUS, BUS_OBJERR),   // synchronous external abort
            0x21 => (SIGBUS, BUS_ADRALN),          // alignment fault
            // Deliberately NOT a panic, unlike the outer EC match below — and that asymmetry is
            // the point, not an inconsistency. EC alone already told us this is an abort, so the
            // SIGNAL is settled (SIGSEGV); an unenumerated DFSC only leaves `si_code` uncertain,
            // and `si_code` is a field nothing in the gate set reads (libstd's SIGSEGV handling
            // keys on `si_addr`, never `si_code`). Once a later task wires this into every stage-1
            // guest fault — including ones that would otherwise record as an uncaught
            // `Event::Crash` — panicking here would crash the RECORDER over an exotic-but-still-
            // recordable guest fault, to buy precision in a field nothing consumes. So: SIGSEGV
            // with the closest access-error code, not a fail-loud abort.
            _ => (SIGSEGV, SEGV_ACCERR),
        },
        0x22 | 0x26 => (SIGBUS, BUS_ADRALN), // PC / SP alignment fault (M51 §3b, native's rows)
        // M51 §3b: native gives ILL_ILLTRP for udf, hlt and 0xffffffff (static native-traps.txt),
        // and si_code 0 for brk, not the Linux-shaped ILL_ILLOPC and TRAP_BRKPT before M51.
        0x00 | 0x0e => (SIGILL, ILL_ILLTRP), // undefined instruction / illegal execution state
        0x3c => (SIGTRAP, 0),                // BRK instruction
        // Unlike the DFSC fallback above, THIS one stays fail-loud: an unmodelled EC means retrace
        // cannot even name which signal this is, not merely which si_code — there is nothing
        // "closest" to default to without risking a plausible lie about the signal itself.
        _ => panic!(
            "signal_of_esr: EC {ec:#x} (esr={esr:#x}) has no modelled signal mapping. It reached \
             the fault path, so it is a real guest fault retrace cannot name — add the class here \
             deliberately rather than defaulting it to SIGSEGV, which would be a plausible lie."),
    }
}

/// M51 §3b: a fault's `(signal, si_code, si_addr)` as native delivers it. `si_addr` is the FAR for
/// an abort and for a misaligned pc (whose FAR is the pc), the pc for a trap (`brk`, an undefined
/// instruction), and 0 for a misaligned SP (static `native-traps.txt`). An unmodelled class panics
/// in `signal_of_esr`, its fail-loud rule (C10): the box converts only a class `convertible_trap`
/// admits, so a class that reaches here unmodelled is a retrace bug.
pub fn siginfo_of(esr: u64, pc: u64, far: u64) -> (u64, u64, u64) {
    let (sig, si_code) = signal_of_esr(esr);
    let si_addr = match (esr >> 26) & 0x3f {
        0x00 | 0x0e | 0x3c => pc,
        0x26 => 0,
        _ => far,
    };
    (sig, si_code, si_addr)
}

/// M51 §3b (R6): whether an EL0 exception of this class is one native turns into a signal, so the
/// box records it as the crash native reports rather than stopping at a wall. `brk` (0x3c) and the
/// PC and SP alignment faults (0x22, 0x26) always are. An undefined instruction (0x00) is only when
/// its word is one of the three native measured as SIGILL `ILL_ILLTRP`: `udf #imm`, `hlt #imm` and
/// `0xffffffff`. Any other undefined word stays a wall (t0 M2: `rndr`'s word walls with EC 0x00; an
/// AMX word arrives as EC 0x3f, not here).
pub fn convertible_trap(esr: u64, word: Option<u32>) -> bool {
    match (esr >> 26) & 0x3f {
        0x3c | 0x22 | 0x26 => true,
        0x00 => matches!(word, Some(w) if w >> 16 == 0 || (w & 0xffe0_001f) == 0xd440_0000 || w == 0xffff_ffff),
        _ => false,
    }
}

/// M51 §3c: Darwin's name for a signal (`<sys/signal.h>`), for the closing line. A number with no
/// name is spelled `signal N`.
pub fn signal_name(sig: u64) -> String {
    const NAMES: [&str; 32] = ["", "SIGHUP", "SIGINT", "SIGQUIT", "SIGILL", "SIGTRAP", "SIGABRT", "SIGEMT",
        "SIGFPE", "SIGKILL", "SIGBUS", "SIGSEGV", "SIGSYS", "SIGPIPE", "SIGALRM", "SIGTERM", "SIGURG",
        "SIGSTOP", "SIGTSTP", "SIGCONT", "SIGCHLD", "SIGTTIN", "SIGTTOU", "SIGIO", "SIGXCPU", "SIGXFSZ",
        "SIGVTALRM", "SIGPROF", "SIGWINCH", "SIGINFO", "SIGUSR1", "SIGUSR2"];
    match usize::try_from(sig).ok().and_then(|i| NAMES.get(i)) {
        Some(n) if !n.is_empty() => (*n).to_owned(),
        _ => format!("signal {sig}"),
    }
}

/// M49 F2 (spec §3d): the stage-1 abort a stage-2 translation fault stands for, or why it must
/// stay loud.
///
/// retrace's stage 1 identity-maps [0, 64 GiB) (`build_tables`), so a guest access to an address
/// nothing backs passes stage 1 and misses stage 2. The abort goes to EL2 (HVF) and the guest's own
/// EL1 vector never runs. Native macOS has no stage 2: the same access is a stage-1 translation
/// fault, which the kernel delivers as SIGSEGV (`faults-native.txt`). This computes the ESR_EL1 a
/// stage-1 fault would carry from the ESR_EL2 HVF reported, so the box can emulate the exception
/// entry and the crash and signal path runs as it does for a stage-1 fault.
///
/// `Err` names why the stop stays a `non-syscall exit`, unless every condition holds:
/// - EC 0x24 or 0x20, a data or instruction abort from a lower EL;
/// - `guest_cpsr` at EL0. To EL2, EL1 is a lower EL too, so the EC cannot tell the guest from
///   retrace's own trampoline and stubs, which run at EL1;
/// - DFSC 0x04..=0x07, a translation fault. A stage-2 permission or access-flag fault means
///   retrace's stage-2 map is wrong, not the guest;
/// - S1PTW (ISS bit 7) clear. Set, the stage-1 table walk itself missed stage 2: retrace's own
///   tables are broken;
/// - FnV (ISS bit 10) clear. Set, the FAR is not valid, and the FAR is what the guest is told.
///
/// The result keeps the EC and IL, and for a data abort WnR (bit 6) and CM (bit 8). It drops ISV
/// and the instruction syndrome, which a stage-1 abort taken to EL1 does not report (every native
/// ESR M49 measured has ISV clear), and its DFSC is 0x07, a level-3 translation fault. Native
/// reports the level of its own walk, which retrace's tables do not reproduce (R2).
pub fn stage2_abort_as_stage1(esr_el2: u64, guest_cpsr: u64) -> Result<u64, String> {
    let ec = (esr_el2 >> 26) & 0x3f;
    if ec != 0x24 && ec != 0x20 {
        return Err(format!("EC {ec:#x} is not a lower-EL data or instruction abort"));
    }
    let el = (guest_cpsr >> 2) & 3;
    if el != 0 {
        return Err(format!("taken at EL{el} (cpsr {guest_cpsr:#x}), so it is retrace's own code"));
    }
    let dfsc = esr_el2 & 0x3f;
    if !(0x04..=0x07).contains(&dfsc) {
        return Err(format!("DFSC {dfsc:#x} is not a translation fault"));
    }
    if esr_el2 & (1 << 7) != 0 {
        return Err("S1PTW is set: the stage-1 table walk missed stage 2, so retrace's tables are broken".into());
    }
    if esr_el2 & (1 << 10) != 0 {
        return Err("FnV is set: the FAR is not valid".into());
    }
    let keep = if ec == 0x24 { (1 << 25) | (1 << 8) | (1 << 6) } else { 1 << 25 };
    Ok((ec << 26) | (esr_el2 & keep) | 0x07)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sigreturn_altstack_flag_decision() {
        let a = |x: u64, y: u64| [x, y, 0, 0, 0, 0, 0, 0];
        assert!(super::is_sigreturn_altstack_flag(&a(0, 0x4000_0000)));
        assert!(super::is_sigreturn_altstack_flag(&a(0, 0x8000_0000)));
        // only the low 32 bits count, as in xnu
        assert!(super::is_sigreturn_altstack_flag(&a(0, 0xffff_ffff_4000_0000)));
        assert!(!super::is_sigreturn_altstack_flag(&a(0x1000, 0x4000_0000)));
        assert!(!super::is_sigreturn_altstack_flag(&a(0, 0x12345)));
        assert!(!super::is_sigreturn_altstack_flag(&a(0, 1)));
    }
    use super::*;

    /// M53 §3c: the iovec set is the eight SDK numbers, and `IOV_MAX` is the measured limit.
    #[test]
    fn is_iovec_names_the_eight_iovec_numbers() {
        for n in [120, 121, 411, 412, 540, 541, 542, 543] { assert!(is_iovec(n), "{n}"); }
        for n in [3, 4, 27, 28, 119, 122, 410, 413, 539, 544] { assert!(!is_iovec(n), "{n}"); }
        assert_eq!(IOV_MAX, 1024);
    }

    /// M50 §3c (B3): the check refuses exactly the numbers `forwarded_shape` cannot forward, and
    /// nothing it can, so its panic is unreachable from a guest.
    #[test]
    fn refusal_before_forward_refuses_exactly_what_cannot_be_forwarded() {
        assert_eq!(refusal_before_forward(3), None, "read (3) has a row and forwards");
        assert_eq!(refusal_before_forward(61), Some(Unsupported::new(WallCategory::Syscalls, "chroot (syscall 61)")));
        assert_eq!(refusal_before_forward(7), None, "wait4 has a row since M63");
        assert_eq!(refusal_before_forward(66).map(|u| u.category), Some(WallCategory::ProcessCreation), "vfork");
        assert_eq!(refusal_before_forward(173).map(|u| u.category), Some(WallCategory::ProcessCreation), "waitid");
        assert_eq!(refusal_before_forward((-38i64) as u64),
            Some(Unsupported::new(WallCategory::Threads, "semaphore_timedwait_trap (mach trap -38)")));
        let nested = (0..600u64).find(|&n| writes_via_nested_pointer(n)).expect("a nested-pointer row");
        let u = refusal_before_forward(nested).unwrap();
        assert!(u.category == WallCategory::Syscalls && u.what.ends_with(", which writes through a pointer inside a struct"),
            "{u:?}");
        // The backstop: every number the check lets through has a row.
        for n in (0..600u64).chain((1..=128i64).map(|t| (-t) as u64)) {
            if refusal_before_forward(n).is_none() { let _ = forwarded_shape(n); }
        }
    }

    /// M52 §3d (C1): no row for -38, -59 or -61, so a misplaced record arm is a wall, never a forward.
    #[test]
    fn the_m52_semaphore_and_yield_traps_cannot_reach_the_generic_forward() {
        for t in [-38i64, -59, -61] { assert!(refusal_before_forward(t as u64).is_some(), "{t}"); }
    }

    /// M59 (C1): no row for -63 either, so the reclaim accounting arm's place before the generic
    /// negative arm is what keeps it from being a wall, and a misplaced arm can never forward it.
    #[test]
    fn the_m59_reclaim_accounting_trap_cannot_reach_the_generic_forward() {
        assert_eq!(MACH_VM_RECLAIM_ACCOUNTING, (-63i64) as u64);
        assert!(refusal_before_forward(MACH_VM_RECLAIM_ACCOUNTING).is_some());
    }

    /// M53 §3b (t0 M2): every number of `m2-rows.tsv` forwards, and the one `_nocancel` twin among
    /// them (408) has exactly its plain form's row.
    #[test]
    fn every_m53_row_is_forwardable_and_shares_its_twins_row() {
        let nums: [i64; 46] = [
            472, 201, 57, 95, 408, 192, 471, 465, 488, 462, 517, 474, 475, 137, 466, 131, 79, 151, 310, 100,
            229, 221, 524, 15, 124, 467, 16, 123, 364, 468, 200, 473, 139, 187, 132, 34, 35,
            234, 235, 236, 237, 238, 239, 240, 241, -25,
        ];
        for n in nums { assert_eq!(refusal_before_forward(n as u64), None, "{n}"); }
        assert_eq!(arg_kinds(408), arg_kinds(95), "fsync_nocancel shares fsync's row");
    }

    /// M53 §3b: `chroot` has no row and stays the standard wall the cleanfail tests use.
    #[test]
    fn chroot_stays_refused_as_the_standard_wall() {
        assert_eq!(refusal_before_forward(61), Some(Unsupported::new(WallCategory::Syscalls, "chroot (syscall 61)")));
    }

    /// M53 C5: the calls M53 emulates have no row, so a misplaced arm is a wall, never a forward
    /// (`setitimer` forwarded would arm retrace's own timer). Guards Tasks 4 and 5.
    #[test]
    fn the_calls_m53_emulates_have_no_row() {
        for n in [83u64, 86, 111, 410, 230, 417, 93, 407, 394, 395] { assert!(arg_kinds(n).is_none(), "{n}"); }
    }

    #[test]
    fn decode_excl_reads_t0s_words() {
        use ExclInsn::*;
        // (a) and dyld's getpid: ldxr w10, [x9]; stxr wzr, w0, [x9]
        assert_eq!(decode_excl(0x885f_7d2a), Some(Load { size: 4, pair: false, rt: 10, rt2: 31, rn: 9 }));
        assert_eq!(decode_excl(0x881f_7d20), Some(Store { size: 4, pair: false, rs: 31, rt: 0, rt2: 31, rn: 9 }));
        // (b): ldaxr x1, [x0]; stlxr w2, x1, [x0]. (c): stlxr w2, x4, [x0]
        assert_eq!(decode_excl(0xc85f_fc01), Some(Load { size: 8, pair: false, rt: 1, rt2: 31, rn: 0 }));
        assert_eq!(decode_excl(0xc802_fc01), Some(Store { size: 8, pair: false, rs: 2, rt: 1, rt2: 31, rn: 0 }));
        assert_eq!(decode_excl(0xc802_fc04), Some(Store { size: 8, pair: false, rs: 2, rt: 4, rt2: 31, rn: 0 }));
        // (d): ldxp x1, x2, [x0]; stxp w3, x4, x5, [x0]. And stlxp w9, x1, x2, [x3]
        assert_eq!(decode_excl(0xc87f_0801), Some(Load { size: 8, pair: true, rt: 1, rt2: 2, rn: 0 }));
        assert_eq!(decode_excl(0xc823_1404), Some(Store { size: 8, pair: true, rs: 3, rt: 4, rt2: 5, rn: 0 }));
        assert_eq!(decode_excl(0xc829_8861), Some(Store { size: 8, pair: true, rs: 9, rt: 1, rt2: 2, rn: 3 }));
    }

    #[test]
    fn decode_excl_covers_every_width_the_acquire_pair_and_an_sp_base() {
        use ExclInsn::*;
        assert_eq!(decode_excl(0x085f_7c01), Some(Load { size: 1, pair: false, rt: 1, rt2: 31, rn: 0 }));  // ldxrb w1, [x0]
        assert_eq!(decode_excl(0x485f_7c01), Some(Load { size: 2, pair: false, rt: 1, rt2: 31, rn: 0 }));  // ldxrh w1, [x0]
        assert_eq!(decode_excl(0x887f_0801), Some(Load { size: 4, pair: true, rt: 1, rt2: 2, rn: 0 }));    // ldxp w1, w2, [x0]
        assert_eq!(decode_excl(0xc87f_8801), Some(Load { size: 8, pair: true, rt: 1, rt2: 2, rn: 0 }));    // ldaxp x1, x2, [x0]
        assert_eq!(decode_excl(0x0802_7c01), Some(Store { size: 1, pair: false, rs: 2, rt: 1, rt2: 31, rn: 0 })); // stxrb w2, w1, [x0]
        assert_eq!(decode_excl(0xc85f_7fe1), Some(Load { size: 8, pair: false, rt: 1, rt2: 31, rn: 31 })); // ldxr x1, [sp]
    }

    #[test]
    fn decode_excl_rejects_every_neighbour_that_does_not_touch_the_monitor() {
        assert_eq!(decode_excl(0x0820_7c82), None); // casp w0, w1, w2, w3, [x4]: o1 = 1 but size<1> = 0
        assert_eq!(decode_excl(0x88df_fc01), None); // ldar w1, [x0]: o2 = 1
        assert_eq!(decode_excl(0x889f_fc01), None); // stlr w1, [x0]
        assert_eq!(decode_excl(0x88a0_7c41), None); // cas w0, w1, [x2]
        assert_eq!(decode_excl(0xb940_0001), None); // ldr w1, [x0]
        assert_eq!(decode_excl(0xd503_201f), None); // nop
    }

    #[test]
    fn decode_excl_reads_clrex_with_any_crm() {
        assert_eq!(decode_excl(0xd503_3f5f), Some(ExclInsn::Clrex)); // clrex (CRm = 15, the default)
        assert_eq!(decode_excl(0xd503_305f), Some(ExclInsn::Clrex)); // clrex #0
        assert_eq!(decode_excl(0xd503_3f9f), None);                   // dsb sy: same space, not clrex
    }

    #[test]
    fn fallthrough_barriers_are_exactly_the_unconditional_transfers() {
        // b, bl, ret, br x16, blr x16, retaa, svc #0x80, brk #0
        for w in [0x1400_0002u32, 0x9400_0002, 0xd65f_03c0, 0xd61f_0200, 0xd63f_0200, 0xd65f_0bff, 0xd400_1001, 0xd420_0000] {
            assert!(is_fallthrough_barrier(w), "{w:#010x} is a barrier");
        }
        // cbnz, b.lo, tbz, ldr, nop, ldxr, add: all fall through
        for w in [0x3500_004au32, 0x5400_0103, 0x3600_0040, 0xb940_0001, 0xd503_201f, 0x885f_7d2a, 0x8b00_0020] {
            assert!(!is_fallthrough_barrier(w), "{w:#010x} falls through");
        }
    }

    #[test]
    fn decode_hvc_and_svc() {
        // From the spike: ESR_EL2 = 0x5a000000 => EC = 0x16 (HVC).
        assert_eq!(ec_of(0x5a000000), Ec::Hvc);
        // EC 0x15 (SVC from AArch64) in bits [31:26].
        assert_eq!(ec_of(0x15 << 26), Ec::Svc);
        assert_eq!(ec_of(0x18 << 26), Ec::SysReg);
        assert_eq!(ec_of(0x32 << 26), Ec::SoftStep);
    }

    #[test]
    fn syscall_numbers() {
        assert_eq!((SYS_READ, SYS_WRITE, SYS_OPEN, SYS_CLOSE, SYS_EXIT), (3,4,5,6,1));
        assert_eq!((SYS_FSTAT, SYS_LSEEK, SYS_MMAP, SYS_MUNMAP, SYS_MPROTECT), (189,199,197,73,74));
        assert_eq!((SYS_SHARED_REGION_CHECK_NP, SYS_SHARED_REGION_MAP_AND_SLIDE_2_NP), (294, 536));
        assert_eq!((SYS_SYSCTL, SYS_GETRLIMIT), (202, 194));
        assert_eq!((CTL_KERN, KERN_USRSTACK64), (1, 59));
        assert_eq!((RLIMIT_STACK, RLIMIT_POSIX_FLAG), (3, 0x1000));
        assert_eq!((SYS_WRITE_NOCANCEL, SYS_CLOSE_NOCANCEL), (397, 399));
    }

    #[test]
    fn signal_syscall_numbers_match_the_sdk() {
        // Resolved from $(xcrun --show-sdk-path)/usr/include/sys/syscall.h on 2026-08-06.
        assert_eq!((SYS_GETPID, SYS_KILL, SYS_SIGACTION, SYS_SIGPROCMASK), (20, 37, 46, 48));
        assert_eq!((SYS_SIGPENDING, SYS_SIGALTSTACK, SYS_SIGSUSPEND, SYS_SIGRETURN), (52, 53, 111, 184));
        assert_eq!((SYS_PTHREAD_KILL, SYS_PTHREAD_SIGMASK, SYS_SIGWAIT), (328, 329, 330));
        assert_eq!((SYS_TERMINATE_WITH_PAYLOAD, SYS_ABORT_WITH_PAYLOAD), (520, 521));
        // sys/signal.h: NSIG == __DARWIN_NSIG == 32; sigset_t is __uint32_t (sys/_types.h:85).
        assert_eq!((NSIG, SIGABRT, SIG_DFL, SIG_IGN), (32, 6, 0, 1));
        assert_eq!((SIG_BLOCK, SIG_UNBLOCK, SIG_SETMASK), (1, 2, 3));
    }

    #[test]
    fn default_action_classifies_the_three_ignored_signals() {
        // SIGCHLD=20, SIGURG=16, SIGWINCH=28 default to ignore; everything else terminates.
        assert_eq!(default_action(20), DefaultAction::Ignore);
        assert_eq!(default_action(16), DefaultAction::Ignore);
        assert_eq!(default_action(28), DefaultAction::Ignore);
        assert_eq!(default_action(SIGABRT), DefaultAction::Terminate);
        assert_eq!(default_action(9), DefaultAction::Terminate);   // SIGKILL
        assert_eq!(default_action(11), DefaultAction::Terminate);  // SIGSEGV
    }

    #[test]
    fn is_signal_syscall_covers_every_intercepted_number_and_nothing_else() {
        for n in [37u64, 46, 48, 52, 53, 111, 410, 184, 328, 329, 330, 520, 521] {
            assert!(is_signal_syscall(n), "{n} must be intercepted");
        }
        // getpid is NOT intercepted — it keeps forwarding, and the raise arm's self-check relies on
        // that: measured, the guest's getpid returns RETRACE's own pid (Task 1 Step 0, answer 2).
        for n in [20u64, 1, 3, 4, 5, 6, 197, 333] {
            assert!(!is_signal_syscall(n), "{n} must keep forwarding");
        }
    }

    // M54 t3: `exec_refusal_errno` (M38's EFAULT for both exec calls) is gone: execve runs in place and a
    // SETEXEC spawn answers through the exec arm. What stays is the SETEXEC predicate.
    #[test]
    fn spawn_setexec_is_the_flag_alone() {
        assert!(!spawn_is_setexec(None));
        assert!(!spawn_is_setexec(Some(0)));
        assert!(spawn_is_setexec(Some(0x0040)));
        assert!(spawn_is_setexec(Some(0x0140)));
        assert_eq!((SYS_EXECVE, SYS_POSIX_SPAWN), (59, 244));
    }

    #[test]
    fn fd_operands_covers_the_measured_surface() {
        for num in [SYS_CLOSE, SYS_CLOSE_NOCANCEL, SYS_READ, SYS_READ_NOCANCEL, SYS_PREAD,
                    SYS_WRITE, SYS_WRITE_NOCANCEL, SYS_FCNTL, SYS_FCNTL_NOCANCEL,
                    SYS_FSTAT, SYS_FSTAT64, SYS_LSEEK, SYS_IOCTL, SYS_DUP,
                    SYS_CONNECT, SYS_CONNECT_NOCANCEL, SYS_SENDTO, SYS_FGETATTRLIST,
                    SYS_OPENAT, SYS_OPENAT_NOCANCEL, SYS_FSTATAT64,
                    SYS_GETDIRENTRIES64, SYS_FSTATFS64, SYS_GETATTRLISTBULK] {
            assert_eq!(fd_operands(num).collect::<Vec<_>>(), [0], "syscall {num} holds its fd in x0");
        }
        assert_eq!(fd_operands(SYS_MMAP).collect::<Vec<_>>(), [4], "mmap's fd is x4, consumed by guest_mmap_file");
        assert_eq!(fd_operands(SYS_DUP2).collect::<Vec<_>>(), [0], "dup2's fd2 is the guest's target slot, not a descriptor to translate");
        // Path-only, fd-free, and fd-RETURNING calls must not have an operand translated.
        for num in [SYS_OPEN, SYS_OPEN_NOCANCEL, SYS_SOCKET, SYS_SHM_OPEN,
                    SYS_EXIT, SYS_MUNMAP, SYS_SYSCTL] {
            assert_eq!(fd_operands(num).count(), 0, "syscall {num} has no fd operand");
        }
        // map_with_linking_np carries its fd INSIDE a guest struct, so it is deliberately absent
        // here — an arg index cannot name it. The box translates it separately.
        assert_eq!(fd_operands(SYS_MAP_WITH_LINKING_NP).count(), 0);
        // fsgetpath(char*, size_t, fsid_t*, uint64_t) (SDK sys/fsgetpath.h:45) takes an fsid_t*
        // identifying a *volume*, not a file descriptor — 427 is deliberately absent from the
        // table (M25-cpython Task 3, Step 1 census).
        assert_eq!(fd_operands(427).count(), 0, "fsgetpath (427) takes no descriptor");
    }

    // M27: 414 was missing from THREE places at once — fd_operands, the forwarded-count clamp, and
    // the diff window — and the missing clamp is the serious one: an unclamped forward lets the
    // host kernel write past the guest buffer's backing. `fd_operands`' own doc comment already
    // states the rule this broke: "A plain-only table fails *silently*."
    #[test]
    fn pread_nocancel_is_treated_exactly_like_pread() {
        assert_eq!(SYS_PREAD_NOCANCEL, 414);
        assert_eq!(fd_operands(SYS_PREAD_NOCANCEL).collect::<Vec<_>>(), fd_operands(SYS_PREAD).collect::<Vec<_>>());
        assert_eq!(dest_buffer(SYS_PREAD_NOCANCEL), dest_buffer(SYS_PREAD));
    }

    // The read family's length is a register. sysctl's is behind a guest pointer — the shape M26's
    // yes/no predicate could not express, and the reason this is a table.
    #[test]
    fn dest_buffer_knows_where_each_length_lives() {
        assert_eq!(dest_buffer(SYS_READ),     Some((1, DestLen::Reg(2))));
        assert_eq!(dest_buffer(SYS_PREAD),    Some((1, DestLen::Reg(2))));
        assert_eq!(dest_buffer(SYS_READ_NOCANCEL), Some((1, DestLen::Reg(2))));
        assert_eq!(dest_buffer(SYS_SYSCTL),   Some((2, DestLen::DerefU64(3))));
        // M34: proc_info's buffer is x4 with `buffersize` in x5; csops and csops_audittoken share
        // `useraddr` x2 with `usersize` in x3. Pinned as the whole view rather than through
        // `diff_window` at one index (`truncguard.rs` does that), so a row that moved its `Dest`
        // to another index fails here by name.
        assert_eq!(dest_buffer(336), Some((4, DestLen::Reg(5))));
        assert_eq!(dest_buffer(169), Some((2, DestLen::Reg(3))));
        assert_eq!(dest_buffer(170), Some((2, DestLen::Reg(3))));
        // M44 t0 M2: getattrlistbulk fills attrBuf (x2) up to the caller's attrBufSize (x3).
        assert_eq!(dest_buffer(SYS_GETATTRLISTBULK), Some((2, DestLen::Reg(3))));
    }

    // Absence must mean "provably writes no buffer we can size", never "not gotten to yet".
    // fsgetpath takes an fsid_t* naming a VOLUME, not a descriptor and not a sized buffer; M25
    // pinned that and it must not silently reopen.
    #[test]
    fn dest_buffer_omits_what_it_should() {
        // 427 as a bare literal, matching how `fd_operands`' existing assertion pins it —
        // there is no SYS_FSGETPATH constant in this crate and this test must not invent one.
        assert_eq!(dest_buffer(427), None, "fsgetpath takes an fsid_t*, not a sized buffer");
        assert_eq!(dest_buffer(SYS_WRITE), None, "write reads the buffer, it does not fill it");
        // M34 Ruling 1: getattrlist/fgetattrlist are kernel-bounded at ATTR_MAX_BUFFER_LONGPATHS
        // (15,360 bytes) and stay `Ptr`. `truncguard.rs` pins that through `diff_window` at
        // index 2 only; this pins the whole view, so a `Dest` at ANY index of either row fails.
        assert_eq!(dest_buffer(220), None,
            "getattrlist is kernel-bounded at 15,360 bytes (ATTR_MAX_BUFFER_LONGPATHS) and stays Ptr");
        assert_eq!(dest_buffer(SYS_FGETATTRLIST), None,
            "fgetattrlist shares getattrlist's packers and their bound, and stays Ptr");
    }

    #[test]
    fn dest_buffer_knows_the_m29_additions() {
        // getdirentries64(fd, buf, bufsize, off_t *position) — destination x1, length x2.
        assert_eq!(dest_buffer(SYS_GETDIRENTRIES64), Some((1, DestLen::Reg(2))));
        // getfsstat64(struct statfs64 *buf, int bufsize, int flags) — destination x0, and the
        // length in x1 is BYTES, not a mount count.
        assert_eq!(dest_buffer(SYS_GETFSSTAT64), Some((0, DestLen::Reg(1))));
        // recvfrom(s, buf, len, flags, sockaddr *from, socklen_t *fromlen) — both spellings.
        assert_eq!(dest_buffer(SYS_RECVFROM), Some((1, DestLen::Reg(2))));
        assert_eq!(dest_buffer(SYS_RECVFROM_NOCANCEL), Some((1, DestLen::Reg(2))));
        // sysctlbyname: the RAW syscall's shape (name, namelen, oldp, oldlenp, newp, newlen) —
        // IDENTICAL indices to `SYS_SYSCTL`, measured against the live kernel (M29 fix round 1;
        // see the `dest_buffer` match arm's comment). It was missing from this table AND from the
        // README's list of what was missing.
        assert_eq!(dest_buffer(SYS_SYSCTLBYNAME), Some((2, DestLen::DerefU64(3))));
    }

    #[test]
    fn recvfrom_translates_its_socket_fd() {
        // sendto (133) has been in fd_operands since the fd table landed; recvfrom was not, so a
        // guest receiving on a socket handed the host kernel an untranslated guest fd — the M10
        // class, and the same both-tables-at-once asymmetry M27 found in pread_nocancel.
        assert_eq!(fd_operands(SYS_RECVFROM).collect::<Vec<_>>(), [0]);
        assert_eq!(fd_operands(SYS_RECVFROM_NOCANCEL).collect::<Vec<_>>(), [0]);
        // getfsstat64 and sysctlbyname take no fd, and must NOT have gained one.
        assert_eq!(fd_operands(SYS_GETFSSTAT64).count(), 0);
        assert_eq!(fd_operands(SYS_SYSCTLBYNAME).count(), 0);
    }

    // M27: these put their destination behind a pointer INSIDE a guest struct (iovec.iov_base,
    // msghdr.msg_iov). forward_and_diff translates only top-level register arguments, so a guest
    // IPA would reach the host kernel AS A HOST ADDRESS. That is not a fidelity gap like the
    // truncation class — it is a potential wild write into retrace's own process.
    //
    // The reading that they would merely EFAULT (guest IPAs being unlikely to be mapped in
    // retrace's process) is an INFERENCE, and the downside of it being wrong is severe. So they are
    // refused by value rather than tested or translated, the way guest_workq_kernreturn refuses an
    // unenumerated opcode. Translating them properly needs the translate_mwl_regions treatment and
    // its own measurement.
    #[test]
    fn the_nested_pointer_family_is_pinned_by_number() {
        for num in [120u64, 411, 27, 401, 540, 480, 381, 0x8000_0000] {
            assert!(writes_via_nested_pointer(num), "syscall {num} must be refused");
        }
        for num in [SYS_READ, SYS_PREAD, SYS_SYSCTL, SYS_WRITE] {
            assert!(!writes_via_nested_pointer(num), "syscall {num} has top-level operands");
        }
    }

    // M30 fix round 1. Every number here is from `sys/syscall.h` on this SDK, checked rather than
    // recalled — the whole family is numeric, so a typo would silently unprotect one spelling while
    // its neighbour stayed safe, which is precisely the `_nocancel` trap M9/M10/M27 each hit.
    #[test]
    fn the_guest_buffer_readers_are_pinned_by_number() {
        for num in [SYS_WRITE, SYS_WRITE_NOCANCEL, 154, 415, 121, 412, 541,
                    SYS_SENDTO, 413, 28, 402, 481, 337, 65, 405] {
            assert!(reads_guest_buffer(num), "syscall {num} hands the kernel guest bytes to read");
        }
        assert!(reads_guest_buffer((-47i64) as u64), "mach_msg2_trap reads its message buffer");

        // The destination-side calls must NOT be listed: they are where the canary earns its keep,
        // and silently disabling the fill for them would leave the milestone shipping a detector
        // that never runs on the very syscalls it was built for.
        for num in [SYS_READ, SYS_READ_NOCANCEL, SYS_PREAD, SYS_SYSCTL, SYS_FSTAT,
                    SYS_GETDIRENTRIES64, SYS_RECVFROM, SYS_GETFSSTAT64, SYS_OPEN, SYS_EXIT] {
            assert!(!reads_guest_buffer(num), "syscall {num} is a destination, not a source");
        }
        // `SYS_FSTAT` in particular: `the_canary_catches_zeros_written_over_zeros` and M28's
        // positive control both drive trap 189, so listing it would turn both green for the wrong
        // reason rather than red.
        assert!(!reads_guest_buffer(SYS_FSTAT));
    }

    #[test]
    fn allocates_fd_covers_every_fd_producing_call() {
        for num in [SYS_OPEN, SYS_OPEN_NOCANCEL, SYS_OPENAT, SYS_DUP, SYS_SOCKET, SYS_SHM_OPEN] {
            assert!(allocates_fd(num), "syscall {num} returns a NEW fd");
        }
        for num in [SYS_CLOSE, SYS_READ, SYS_PREAD, SYS_MMAP, SYS_FCNTL, SYS_EXIT, SYS_IOCTL] {
            assert!(!allocates_fd(num), "syscall {num} does not return a new fd");
        }
        // dup2 names its own target slot, so it is NOT bound like the others — M37 models it in
        // the box (`guest_dup2`) and the return IS the target. See allocates_fd's doc comment.
        assert!(!allocates_fd(SYS_DUP2), "dup2 returns its own target slot, not a fresh allocation");
    }

    /// The M9 defect generalized. `jq` reaches the kernel through 396/397/398/399/406 and never
    /// through 3/4/5/6 for those operations — a plain-only table forwards a raw guest fd silently.
    #[test]
    fn nocancel_variants_are_tabled_beside_their_plain_forms() {
        assert_eq!(fd_operands(SYS_READ).collect::<Vec<_>>(), fd_operands(SYS_READ_NOCANCEL).collect::<Vec<_>>());
        assert_eq!(fd_operands(SYS_WRITE).collect::<Vec<_>>(), fd_operands(SYS_WRITE_NOCANCEL).collect::<Vec<_>>());
        assert_eq!(fd_operands(SYS_CLOSE).collect::<Vec<_>>(), fd_operands(SYS_CLOSE_NOCANCEL).collect::<Vec<_>>());
        assert_eq!(fd_operands(SYS_FCNTL).collect::<Vec<_>>(), fd_operands(SYS_FCNTL_NOCANCEL).collect::<Vec<_>>());
        assert_eq!(allocates_fd(SYS_OPEN), allocates_fd(SYS_OPEN_NOCANCEL));
    }

    // M33: the table behind the five views.
    #[test]
    fn arg_kinds_reproduces_the_read_family_shape() {
        use ArgKind::*;
        let s = arg_kinds(SYS_READ).expect("read has a row");
        assert_eq!(s.args, &[Fd, Dest(DestLen::Reg(2)), Scalar]);
        assert_eq!(s.ret, Ret::Plain);
        assert_eq!(arg_kinds(SYS_READ), arg_kinds(SYS_READ_NOCANCEL), "the _nocancel spelling shares the row");
        assert_eq!(arg_kinds(SYS_OPEN).unwrap().ret, Ret::Fd);
    }

    #[test]
    #[should_panic(expected = "has no arg_kinds row")]
    fn an_unenumerated_syscall_panics_by_name() {
        // 8 is the kernel's `nosys` slot (old creat): no syscall lives there, so no row ever will.
        let _ = forwarded_shape(8);
    }

    // `dest_buffer` returns ONE destination and the clamp/window consult it — a row with two
    // `Dest` arguments would silently pick the first. The schema forbids it.
    #[test]
    fn no_row_has_more_than_one_dest_argument_or_more_than_eight_arguments() {
        // The same domain the equivalence sweep walks: BSD numbers, mach traps, and the
        // MAC_SYSCALL_MAGIC band (0x8000_0000 has a row since M33 t5).
        let domain = (0..=1023u64)
            .chain((1..=128i64).map(|n| (-n) as u64))
            .chain(0x8000_0000u64..=0x8000_000f);
        for num in domain {
            if let Some(s) = arg_kinds(num) {
                assert!(s.args.len() <= 8, "syscall {} has {} arguments", num as i64, s.args.len());
                let dests = s.args.iter().filter(|k| matches!(k, ArgKind::Dest(_))).count();
                assert!(dests <= 1, "syscall {} has {dests} Dest arguments", num as i64);
            }
        }
    }

    // M33 t5: the decoded lengths and directions ioctl's row states for the four request codes
    // the census saw (2026-09-12, `ioctl_requests.txt`) are checked facts, not prose — decoded
    // per sys/ioccom.h. The `<= IOCPARM_MASK` bound itself is not asserted here because
    // `iocparm_len` masks with it and the assertion would be tautological; the bound is the
    // decoder's definition. DTRACEHIOC_ADDDOF is the nested one (an 8-byte IN parameter that IS
    // a pointer), and its decode is pinned separately so the row's story stays tied to a number.
    #[test]
    fn ioctl_request_codes_the_corpora_issue_decode_as_the_row_states() {
        const FIODTYPE: u64 = 0x4004_667a;
        const TIOCGWINSZ: u64 = 0x4008_7468;
        const TIOCGETA: u64 = 0x4048_7413;
        const DTRACEHIOC_ADDDOF: u64 = 0x8008_6804;
        // (len, IN, OUT) — the three facts the row's table states per request.
        let decode = |req: u64| (iocparm_len(req), req & IOC_IN != 0, req & IOC_OUT != 0);
        assert_eq!(decode(FIODTYPE), (4, false, true));
        assert_eq!(decode(TIOCGWINSZ), (8, false, true));
        assert_eq!(decode(TIOCGETA), (72, false, true));
        // `_IOW('h', 4, user_addr_t)`: one 8-byte parameter copied IN, group 'h', number 4.
        assert_eq!(decode(DTRACEHIOC_ADDDOF), (8, true, false), "the parameter is one user_addr_t");
        assert_eq!(((DTRACEHIOC_ADDDOF >> 8) & 0xff, DTRACEHIOC_ADDDOF & 0xff), (b'h' as u64, 4));
    }

    // M33 t5: the mach-trap constants `arg_kinds` matches by name, pinned to the selectors xnu's
    // osfmk/mach/syscall_sw.h assigns (read from the fetched header, not from memory) and to the
    // two the retrace-core dispatch already carried privately (-28 task_self, -10 vm_allocate).
    #[test]
    fn mach_trap_constants_match_syscall_sw_h() {
        let expect: [(u64, i64); 15] = [
            (MACH_VM_ALLOCATE_TRAP, -10), (MACH_VM_DEALLOCATE_TRAP, -12), (MACH_VM_PROTECT_TRAP, -14),
            (MACH_VM_MAP_TRAP, -15), (MACH_PORT_DEALLOCATE_TRAP, -18), (MACH_PORT_MOD_REFS_TRAP, -19),
            (MACH_PORT_CONSTRUCT_TRAP, -24), (MACH_PORT_DESTRUCT_TRAP, -25), (MACH_REPLY_PORT_TRAP, -26), (MACH_THREAD_SELF_TRAP, -27),
            (MACH_TASK_SELF_TRAP, -28), (MACH_HOST_SELF_TRAP, -29),
            (MACH_THREAD_GET_SPECIAL_REPLY_PORT_TRAP, -50), (MACH_HOST_CREATE_MACH_VOUCHER_TRAP, -70),
            (MACH_TIMEBASE_INFO_TRAP, -89),
        ];
        for (k, n) in expect {
            assert_eq!(k as i64, n);
            assert!(arg_kinds(k).is_some(), "mach trap {n} has no row");
        }
    }

    // M38: pipe's two-descriptor return is bound as a PAIR — not through `allocates_fd` (that
    // view binds one return and would alias) but through `returns_fd_pair`.
    #[test]
    fn pipe_return_is_a_pair_and_both_are_bound() {
        assert_eq!(arg_kinds(42).unwrap().ret, Ret::FdPair);
        assert!(!allocates_fd(42), "binding one of pipe's two descriptors would alias");
        assert!(returns_fd_pair(42));
        assert!(!returns_fd_pair(SYS_OPEN) && !returns_fd_pair(SYS_DUP));
    }

    // M38: fcntl/ioctl's third argument is COMMAND-dependent. The per-command table answers for
    // the commands the M33 census saw plus the two dup commands; anything else keeps the row's
    // `Ptr` (spec R5 — an unchanged default, not a panic).
    #[test]
    fn fcntl_and_ioctl_third_argument_kind_follows_the_command() {
        use ArgKind::*;
        let args = |cmd: u64| { let mut a = [0u64; 8]; a[1] = cmd; a };
        for cmd in [F_DUPFD, F_GETFD, F_SETFD, F_GETFL, F_SETFL, F_NOCACHE, F_DUPFD_CLOEXEC, F_SETOWN, F_RDAHEAD,
                    F_NODIRECT, F_SINGLE_WRITER, F_SETNOSIGPIPE, F_SETPROTECTIONCLASS] {
            assert_eq!(shape_of(SYS_FCNTL, &args(cmd)).args[2], Scalar, "fcntl cmd {cmd}");
            assert_eq!(shape_of(SYS_FCNTL_NOCANCEL, &args(cmd)).args[2], Scalar, "fcntl_nocancel cmd {cmd}");
        }
        for cmd in [F_PREALLOCATE, F_GETPATH, F_ADDFILESIGS_RETURN, F_CHECK_LV] {
            assert_eq!(shape_of(SYS_FCNTL, &args(cmd)).args[2], Ptr, "fcntl cmd {cmd}");
        }
        // FW-R/FW-R2: the header's int and no-argument commands, and an FS-specific command carrying no data, are integers.
        for cmd in [5, 51, 85, 40, 107, 106, 110, 70, 0x1_0000 | 0x2000_0000] {
            assert_eq!(shape_of(SYS_FCNTL, &args(cmd)).args[2], Scalar, "fcntl cmd {cmd}");
        }
        // FW-R2: an unlisted command keeps the row's Ptr, and the FS-specific base follows the ioctl encoding.
        for cmd in [56, 999, 0x1_0000 | IOC_IN | (8 << 16)] {
            assert_eq!(shape_of(SYS_FCNTL, &args(cmd)).args[2], Ptr, "fcntl cmd {cmd:#x}");
        }
        for cmd in [FIOCLEX, FIONCLEX] {
            assert_eq!(shape_of(SYS_IOCTL, &args(cmd)).args[2], Scalar, "ioctl cmd {cmd:#x}");
        }
        assert_eq!(shape_of(SYS_IOCTL, &args(0x4004_667f)).args[2], Ptr, "FIONREAD stays Ptr");
        // Every position but the third is the row's, and a non-fcntl number is the row itself.
        assert_eq!(shape_of(SYS_FCNTL, &args(F_SETFD)).args[0], Fd);
        assert!(std::ptr::eq(shape_of(SYS_READ, &args(0)), forwarded_shape(SYS_READ)));
    }

    // FW-2: the buffer's direction follows the op word, in every view that names a destination.
    #[test]
    fn a_buffer_the_kernel_only_reads_is_not_a_destination() {
        use ArgKind::*;
        let a = |n: u64, w: usize, op: u64| { let mut a = [0u64; 8]; a[w] = op; let _ = n; a };
        assert_eq!(shape_of(336, &a(336, 0, PROC_INFO_CALL_SETCONTROL)).args[4], Source);
        assert_eq!(shape_of(336, &a(336, 0, PROC_INFO_CALL_SET_DYLD_IMAGES)).args[4], Scalar);
        assert!(matches!(shape_of(336, &a(336, 0, 2)).args[4], Dest(_)), "PIDINFO still fills its buffer");
        assert_eq!(dest_buffer_for(336, &a(336, 0, 5)), None);
        assert_eq!(dest_buffer_for(336, &a(336, 0, 15)), None);
        assert_eq!(dest_buffer_for(336, &a(336, 0, 2)), dest_buffer(336));
        for num in [169, 170] {
            assert_eq!(shape_of(num, &a(num, 1, 1)).args[2], Source, "csops {num} SET_STATUS");
            assert_eq!(shape_of(num, &a(num, 1, 9)).args[2], Source, "csops {num} SETEXECSEG");
            assert!(matches!(shape_of(num, &a(num, 1, 0)).args[2], Dest(_)), "csops {num} STATUS fills");
            assert_eq!(dest_buffer_for(num, &a(num, 1, 1)), None);
            assert_eq!(dest_buffer_for(num, &a(num, 1, 0)), dest_buffer(num));
        }
        assert_eq!(shape_of(483, &a(483, 0, CSR_SYSCALL_CHECK)).args[1], Source);
        assert_eq!(shape_of(483, &a(483, 0, 1)).args[1], Ptr, "get_active_config copies out");
    }

    // FW-1: the pointers retrace dereferences itself are the ones the pre-forward check must judge in full.
    #[test]
    fn the_serviced_pointers_are_the_ones_retrace_dereferences() {
        for (num, i) in [(SYS_SIGACTION, 1), (SYS_SIGACTION, 2), (SYS_SIGALTSTACK, 0), (SYS_SIGALTSTACK, 1),
                         (SYS_SIGPROCMASK, 1), (SYS_SIGPROCMASK, 2), (SYS_SIGPENDING, 0), (SYS_GETRLIMIT, 1)] {
            assert!(serviced_pointer(num, i), "{num} arg {i}");
        }
        assert!(!serviced_pointer(SYS_FCNTL, 2) && !serviced_pointer(SYS_IOCTL, 2), "an int may ride there");
        assert!(!serviced_pointer(SYS_SIGACTION, 0));
    }

    #[test]
    fn f_dupfd_is_recognised_by_number_and_command() {
        let a = |n: u64, cmd: u64| { let mut a = [0u64; 8]; a[0] = n; a[1] = cmd; a };
        assert!(is_fcntl_dupfd(SYS_FCNTL, &a(4, F_DUPFD)));
        assert!(is_fcntl_dupfd(SYS_FCNTL_NOCANCEL, &a(4, F_DUPFD_CLOEXEC)));
        assert!(!is_fcntl_dupfd(SYS_FCNTL, &a(4, F_SETFD)));
        assert!(!is_fcntl_dupfd(SYS_DUP, &a(4, F_DUPFD)));
    }

    #[test]
    fn m10_syscall_numbers() {
        assert_eq!((SYS_DUP, SYS_IOCTL, SYS_DUP2, SYS_FCNTL), (41, 54, 90, 92));
        assert_eq!((SYS_SOCKET, SYS_CONNECT, SYS_SENDTO), (97, 98, 133));
        assert_eq!((SYS_FGETATTRLIST, SYS_SHM_OPEN, SYS_FSTAT64), (228, 266, 339));
        assert_eq!((SYS_READ_NOCANCEL, SYS_OPEN_NOCANCEL, SYS_FCNTL_NOCANCEL), (396, 398, 406));
        assert_eq!((SYS_OPENAT, SYS_FSTATAT64, SYS_MAP_WITH_LINKING_NP), (463, 470, 550));
        assert_eq!((MWL_REGION_STRIDE, MWL_MAX_REGION_COUNT, AT_FDCWD), (32, 5, -2));
    }

    #[test]
    fn m25_syscall_numbers() {
        assert_eq!((SYS_GETDIRENTRIES64, SYS_FSTATFS64), (344, 346));
    }

    #[test]
    fn m44_syscall_numbers() {
        assert_eq!((SYS_OPENAT_NOCANCEL, SYS_CONNECT_NOCANCEL), (464, 409));
        assert_eq!((SYS_STATFS64, SYS_GETATTRLISTBULK), (345, 461));
    }

    // M37: the fd half of both predicates lives in the box (`Box_::is_console_write` /
    // `is_console_close`, table-driven — see `retrace-box/tests/fdtable.rs`); what stays here is
    // the NUMBER half, and the M9 trap it guards is the _nocancel variant.
    #[test]
    fn close_syscall_covers_both_close_variants() {
        for num in [SYS_CLOSE, SYS_CLOSE_NOCANCEL] {
            assert!(is_close_syscall(num), "{num} is a close");
        }
        assert!(!is_close_syscall(SYS_WRITE), "only close is faked; write is mirrored");
        assert!(!is_close_syscall(SYS_DUP2), "dup2 displaces a slot; it is not a close");
    }

    #[test]
    fn write_syscall_covers_both_write_variants() {
        for num in [SYS_WRITE, SYS_WRITE_NOCANCEL] {
            assert!(is_write_syscall(num), "{num} is a write");
        }
        // Anything else is a normal syscall even on fd 1 — only the write family is mirrored.
        assert!(!is_write_syscall(SYS_READ));
        assert!(!is_write_syscall(SYS_CLOSE));
    }

    #[test]
    fn decodes_aut_destination_register() {
        // AUTDB x16, x17 — the observed objc fault at addClassTableEntry+0x70.
        assert_eq!(decode_aut_rd(0xDAC1_1E30), Some(16));
        // Each register variant returns Rd (bits [4:0]).
        assert_eq!(decode_aut_rd(0xDAC1_1000 | (1 << 5)), Some(0));        // AUTIA x0, x1
        assert_eq!(decode_aut_rd(0xDAC1_1400 | (2 << 5) | 3), Some(3));    // AUTIB x3, x2
        assert_eq!(decode_aut_rd(0xDAC1_1800 | (10 << 5) | 9), Some(9));   // AUTDA x9, x10
        assert_eq!(decode_aut_rd(0xDAC1_3800 | 30), Some(30));            // AUTDZA x30 (Z form)
        // Not an AUT-with-Rd: NOP, and PACIA (a SIGN, base 0xDAC1_0000) must return None.
        assert_eq!(decode_aut_rd(0xD503_201F), None);                     // NOP
        assert_eq!(decode_aut_rd(0xDAC1_0000 | (1 << 5)), None);          // PACIA x0, x1 (sign)
    }

    #[test]
    fn decodes_instruction_and_data_aborts() {
        assert_eq!(ec_of(0x20u64 << 26), Ec::InstrAbort);
        assert_eq!(ec_of(0x21u64 << 26), Ec::InstrAbort);
        assert_eq!(ec_of(0x24u64 << 26), Ec::DataAbort);
    }

    #[test]
    fn signal_of_esr_maps_the_fault_classes_by_dfsc() {
        // EC 0x24 = data abort from a lower EL. DFSC lives in ISS[5:0].
        // 0b0001LL (0x04..0x07) = translation fault  -> SEGV_ACCERR, native's measured answer (M49 R1)
        assert_eq!(signal_of_esr(0x9200_0006), (SIGSEGV, SEGV_ACCERR), "translation fault, level 2");
        assert_eq!(signal_of_esr(0x9200_0005), (SIGSEGV, SEGV_ACCERR), "translation fault, level 1");
        // 0b0011LL (0x0C..0x0F) = permission fault -> SIGBUS/BUS_ADRALN on Darwin (M13, measured by
        // spikes/protnone.c) rather than the Linux-shaped SEGV_ACCERR this row used to assert.
        assert_eq!(signal_of_esr(0x9200_000f), (SIGBUS, BUS_ADRALN), "permission fault, level 3");
        // 0b0010LL (0x08..0x0B) = access-flag fault -> also an access error
        assert_eq!(signal_of_esr(0x9200_0009), (SIGSEGV, SEGV_ACCERR), "access flag fault");
        // 0x21 = alignment fault -> SIGBUS
        assert_eq!(signal_of_esr(0x9200_0021), (SIGBUS, BUS_ADRALN), "alignment fault");
        // 0x10..0x13 = synchronous external abort -> SIGBUS/BUS_OBJERR
        assert_eq!(signal_of_esr(0x9200_0010), (SIGBUS, BUS_OBJERR), "external abort");
    }

    // M13: the permission-fault row, MEASURED (spikes/protnone.c) rather than assumed. Every fault
    // M6/M11/M12 ever recorded was a TRANSLATION fault, so this row shipped unexercised for six
    // milestones. Darwin's ux_exception maps KERN_PROTECTION_FAILURE to SIGBUS, not to what the
    // Linux-shaped table said.
    #[test]
    fn a_permission_fault_takes_the_darwin_signal() {
        // DFSC 0x0f = permission fault, level 3. Bit 6 of the ISS is WnR: 0 = load, 1 = store.
        assert_eq!(signal_of_esr(0x9200_000f), (SIGBUS, BUS_ADRALN), "permission fault, load");
        assert_eq!(signal_of_esr(0x9200_004f), (SIGBUS, BUS_ADRALN), "permission fault, store");
        // The control that must NOT move: an unmapped address is a TRANSLATION fault and stays
        // SIGSEGV (since M49 with SEGV_ACCERR, R1), which is what crashy_e2e and segv_rust_e2e rest
        // on.
        assert_eq!(signal_of_esr(0x9200_0006), (SIGSEGV, SEGV_ACCERR), "translation fault, level 2");
    }

    #[test]
    fn signal_of_esr_maps_instruction_aborts_the_same_way() {
        // EC 0x20 = instruction abort from a lower EL; same DFSC encoding.
        assert_eq!(signal_of_esr(0x8200_0006), (SIGSEGV, SEGV_ACCERR));
        assert_eq!(signal_of_esr(0x8200_000f), (SIGBUS, BUS_ADRALN));
    }

    // M49 R1: native delivers SEGV_ACCERR for every translation fault it was measured on
    // (`docs/sweep-evidence/2026-10-06-m49-static/faults-native.txt`): page 0, a store at 0, a
    // released page, 1 GiB, the TSD page, a wild pointer and a call through NULL. These are the
    // ESRs native's own handler read out of its mcontext in those runs.
    #[test]
    fn a_translation_fault_is_segv_accerr_as_native_measures_it() {
        for esr in [0x9200_0006, 0x9200_0046, 0x9200_0007, 0x9200_0005, 0x8200_0006] {
            assert_eq!(signal_of_esr(esr), (SIGSEGV, SEGV_ACCERR), "native's ESR {esr:#x}");
        }
    }

    // M49 F2 (§3d): the stage-1 ESR a stage-2 translation fault stands for. The inputs are
    // syndromes HVF reported for guest aborts (`faults-retrace.txt` and the plan's probes); each
    // output is what a stage-1 level-3 translation fault reports to EL1 (R2).
    #[test]
    fn a_stage2_data_abort_at_el0_becomes_a_level3_stage1_translation_fault() {
        let el0t = 0;
        // ISV and the instruction syndrome (SAS, SRT, SF) go: a stage-1 abort taken to EL1 never
        // reports them (every native ESR measured has ISV clear). IL stays; the DFSC becomes 0x07.
        assert_eq!(stage2_abort_as_stage1(0x93c8_8007, el0t), Ok(0x9200_0007), "a load at 0x10 (null10)");
        assert_eq!(stage2_abort_as_stage1(0x93c8_8006, el0t), Ok(0x9200_0007), "a load at 1 GiB, level 2 at stage 2");
        // WnR (bit 6) stays: a store is reported as a store.
        assert_eq!(stage2_abort_as_stage1(0x93c8_8047, el0t), Ok(0x9200_0047), "a store (null0st, deeprec)");
        assert_eq!(stage2_abort_as_stage1(0x9301_0046, el0t), Ok(0x9200_0047), "wildstore.s's strb");
        // CM (bit 8) stays: a cache-maintenance access is reported as one.
        assert_eq!(stage2_abort_as_stage1(0x9200_0146, el0t), Ok(0x9200_0147), "a cache-maintenance fault");
        // Only the EL is read from the PSTATE: flags do not change the answer.
        assert_eq!(stage2_abort_as_stage1(0x93c8_8007, 0x6000_0000), Ok(0x9200_0007), "NZCV set");
    }

    #[test]
    fn a_stage2_instruction_abort_at_el0_keeps_only_its_class_and_length() {
        // `jumpgone`: a call into a released PROT_EXEC page (HVF reported 0x82000006).
        assert_eq!(stage2_abort_as_stage1(0x8200_0006, 0), Ok(0x8200_0007));
        // Bit 6 is RES0 in an instruction abort's ISS, and bit 8 too: neither is carried.
        assert_eq!(stage2_abort_as_stage1(0x8200_0146, 0), Ok(0x8200_0007));
    }

    #[test]
    fn a_stage2_abort_taken_at_el1_stays_loud() {
        // To EL2, EL1 is a lower EL too, so the EC cannot tell retrace's trampoline or a stub from
        // the guest; the PSTATE's EL can. 0x3c5 is EL1h, what the vector and the stubs run at.
        let why = stage2_abort_as_stage1(0x93c8_8007, 0x3c5).unwrap_err();
        assert!(why.contains("EL1"), "{why}");
    }

    #[test]
    fn a_stage2_abort_on_a_stage1_table_walk_stays_loud() {
        // S1PTW (ISS bit 7): the walk itself missed stage 2, so retrace's own tables are broken.
        let why = stage2_abort_as_stage1(0x93c8_8087, 0).unwrap_err();
        assert!(why.contains("S1PTW"), "{why}");
    }

    #[test]
    fn a_stage2_abort_with_an_invalid_far_stays_loud() {
        // FnV (ISS bit 10): the FAR is not valid, and it is what the guest would be told.
        let why = stage2_abort_as_stage1(0x93c8_8407, 0).unwrap_err();
        assert!(why.contains("FnV"), "{why}");
    }

    #[test]
    fn a_stage2_abort_that_is_not_a_translation_fault_stays_loud() {
        // A stage-2 permission or access-flag fault means retrace's stage-2 map is wrong.
        for esr in [0x9200_000f, 0x9200_000b, 0x8200_000f] {
            let why = stage2_abort_as_stage1(esr, 0).unwrap_err();
            assert!(why.contains("not a translation fault"), "{esr:#x}: {why}");
        }
    }

    #[test]
    fn a_syndrome_that_is_not_a_lower_el_abort_is_never_converted() {
        // EC 0x25 (a same-EL data abort), 0x18 (a trapped sysreg access), 0x16 (an HVC).
        for esr in [0x9600_0007, 0x6200_0000, 0x5a00_0000] {
            let why = stage2_abort_as_stage1(esr, 0).unwrap_err();
            assert!(why.contains("not a lower-EL data or instruction abort"), "{esr:#x}: {why}");
        }
    }

    #[test]
    fn signal_of_esr_maps_the_non_abort_classes() {
        // M51 §3b: native's rows (static native-traps.txt), not the Linux-shaped ones before M51.
        assert_eq!(signal_of_esr(0x9a00_0000), (SIGBUS, BUS_ADRALN), "EC 0x26: SP alignment");
        assert_eq!(signal_of_esr(0x8a00_0000), (SIGBUS, BUS_ADRALN), "EC 0x22: PC alignment");
        assert_eq!(signal_of_esr(0x0200_0000), (SIGILL, ILL_ILLTRP), "EC 0x00: udf, hlt, 0xffffffff");
        assert_eq!(signal_of_esr(0x3a00_0000), (SIGILL, ILL_ILLTRP), "EC 0x0e: illegal execution state");
        assert_eq!(signal_of_esr(0xf200_f000), (SIGTRAP, 0), "EC 0x3c: brk, si_code 0 natively");
    }

    #[test]
    fn siginfo_of_puts_si_addr_where_native_does() {
        // M51 §3b: si_addr is the FAR for an abort and a misaligned pc, the pc for a trap, and 0 for a
        // misaligned SP (static native-traps.txt).
        let (pc, far) = (0x1_0000_0a0c, 0x4000_dead_0000);
        assert_eq!(siginfo_of(0x9200_0007, pc, far), (SIGSEGV, SEGV_ACCERR, far), "a data abort");
        assert_eq!(siginfo_of(0x8a00_0000, pc + 2, pc + 2), (SIGBUS, BUS_ADRALN, pc + 2), "a misaligned pc");
        assert_eq!(siginfo_of(0x9a00_0000, pc, 0), (SIGBUS, BUS_ADRALN, 0), "a misaligned SP");
        assert_eq!(siginfo_of(0x0200_0000, pc, 0), (SIGILL, ILL_ILLTRP, pc), "udf");
        assert_eq!(siginfo_of(0xf200_f000, pc, 0), (SIGTRAP, 0, pc), "brk");
    }

    #[test]
    fn convertible_trap_admits_only_what_native_defines() {
        // M51 R6: brk, the alignment faults, and the three undefined words native gives SIGILL for.
        for esr in [0xf200_0001, 0x8a00_0000, 0x9a00_0000] { assert!(convertible_trap(esr, None), "{esr:#x}"); }
        for w in [0x0000_0000, 0x0000_1234, 0xd440_0000, 0xd45f_ffe0, 0xffff_ffff] {
            assert!(convertible_trap(0x0200_0000, Some(w)), "{w:#010x}");
        }
        for w in [0x0020_1220, 0xd400_0001, 0xd440_0001] {
            assert!(!convertible_trap(0x0200_0000, Some(w)), "{w:#010x}: native does not define it as SIGILL");
        }
        assert!(!convertible_trap(0x0200_0000, None), "an unreadable word is not judged");
        assert!(!convertible_trap(0x6200_0000, None), "EC 0x18: a trapped system register stays a wall");
    }

    #[test]
    fn signal_name_spells_darwins_names() {
        // <sys/signal.h>: the closing line's names (M51 §3c).
        for (sig, name) in [(4, "SIGILL"), (5, "SIGTRAP"), (6, "SIGABRT"), (7, "SIGEMT"), (8, "SIGFPE"),
                            (10, "SIGBUS"), (11, "SIGSEGV"), (12, "SIGSYS"), (29, "SIGINFO"), (31, "SIGUSR2")] {
            assert_eq!(signal_name(sig), name, "{sig}");
        }
        assert_eq!(signal_name(0), "signal 0", "no signal 0");
        assert_eq!(signal_name(32), "signal 32", "past NSIG");
    }

    // The measured ESR from spikes/sigtramp.c, end to end. A store to an unmapped page.
    #[test]
    fn signal_of_esr_classifies_the_measured_probe_esr() {
        assert_eq!(signal_of_esr(0x9200_0046), (SIGSEGV, SEGV_ACCERR),
            "0x92000046 is what the host kernel put in the probe's mcontext: EC 0x24, WnR set, DFSC 0x06; the host delivered SEGV_ACCERR, which M49 R1 now matches");
    }

    /// Covers the outer match's fail-loud fallback. EC 0x01 (trapped WFI/WFE) is a real AArch64
    /// exception class but one `signal_of_esr` deliberately does not model — an unmodelled EC means
    /// retrace cannot name even the SIGNAL, so it panics rather than guess.
    #[test]
    #[should_panic(expected = "EC 0x1")]
    fn signal_of_esr_panics_on_an_unmodelled_ec() {
        signal_of_esr(0x0400_0000); // EC 0x01 << 26
    }

    /// Covers the inner match's silent fallback: an abort EC (so the SIGNAL is settled) paired
    /// with a DFSC outside every enumerated range. `0x00` ("address size fault, level 0" in the
    /// real DFSC table) is not translation/access-flag/permission/external-abort/alignment, so it
    /// falls to the default arm. Unlike the EC fallback above, this one must NOT panic — see the
    /// comment on that arm for why the two fallbacks deliberately differ.
    #[test]
    fn signal_of_esr_defaults_an_unenumerated_dfsc_on_a_known_abort() {
        assert_eq!(signal_of_esr(0x9200_0000), (SIGSEGV, SEGV_ACCERR),
            "EC 0x24 (data abort) with DFSC 0x00: signal is settled, si_code defaults");
    }

    #[test]
    fn signal_constants_match_the_sdk() {
        assert_eq!((SIGILL, SIGTRAP, SIGFPE, SIGBUS, SIGSEGV), (4, 5, 8, 10, 11));
        assert_eq!((SEGV_MAPERR, SEGV_ACCERR), (1, 2));
        assert_eq!((BUS_ADRALN, BUS_ADRERR, BUS_OBJERR), (1, 2, 3));
        assert_eq!((SA_ONSTACK, SA_RESTART, SA_RESETHAND, SA_NODEFER, SA_SIGINFO),
                   (0x1, 0x2, 0x4, 0x10, 0x40));
        assert_eq!((SS_ONSTACK, SS_DISABLE), (0x1, 0x4));
        assert_eq!(UC_FLAVOR, 30, "measured in spikes/sigtramp.c as x1 on trampoline entry");
        assert_eq!(SI_USER, 0x10001, "measured by spikes/sigabi.c");
    }

    // M51 §3h (C3): msync's address is the range it syncs, not a buffer; its length and every
    // buffer are not region addresses.
    #[test]
    fn region_address_names_ranges_and_no_buffer() {
        assert!(region_address(65, 0) && region_address(405, 0), "msync's addr");
        assert!(!region_address(65, 1) && !region_address(SYS_READ, 1) && !region_address(SYS_WRITE, 1));
        // t0 M6: sigpending's set is swallowed when bad; sigaction's and sigaltstack's old values are written.
        assert!(ignores_bad_out_pointer(SYS_SIGPENDING, 0) && !ignores_bad_out_pointer(SYS_SIGACTION, 2));
        assert!(writes_through_ptr(SYS_SIGACTION, 2) && writes_through_ptr(SYS_SIGALTSTACK, 1));
        assert!(!writes_through_ptr(SYS_SIGACTION, 1) && !writes_through_ptr(SYS_SIGALTSTACK, 0));
        assert_eq!((fixed_span(SYS_SIGACTION, 1), fixed_span(SYS_SIGACTION, 2), fixed_span(SYS_SIGALTSTACK, 1)),
                   (Some(24), Some(16), Some(24)));
        assert_eq!(fixed_span(SYS_READ, 1), None);
    }

    // M51 §3h (I-1): a `Ptr` row position says nothing about which way the kernel copies, so every one
    // is classified in `ptr_use`, and a new row cannot be added without saying. The classified position
    // must also be a `Ptr` (a stale entry for a changed row fails here too).
    #[test]
    fn every_ptr_position_is_classified_as_read_or_write() {
        let (mut ptrs, mut bad) = (0, Vec::new());
        for num in (0..1024u64).chain((1..=200u64).map(|n| (-(n as i64)) as u64)) {
            let Some(shape) = arg_kinds(num) else { continue };
            for (i, k) in shape.args.iter().enumerate() {
                match (k, ptr_use(num, i)) {
                    (ArgKind::Ptr, Some(_)) => ptrs += 1,
                    (ArgKind::Ptr, None) => bad.push(format!("syscall {num} position {i} is a Ptr that ptr_use leaves unclassified")),
                    (_, Some(u)) => bad.push(format!("syscall {num} position {i} is classified {u:?} but its row does not say Ptr")),
                    _ => {}
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        assert!(ptrs > 50, "the walk found the Ptr positions ({ptrs})");
    }

    #[test]
    fn thread_syscall_numbers_are_the_darwin_ones() {
        // Measured on macOS 26 (M14 Task 2): a NON-threading Rust guest already issues 366 and 372.
        //
        // SYS_ULOCK_WAKE is here because M14's plan MISLABELED 516 as `__ulock_wait2` (it is
        // `__ulock_wake`; `__ulock_wait2` is 544), and a wrong syscall number sitting unexercised is
        // exactly what this cross-check exists to catch — the same shape as M13's `signal_of_esr`
        // row. All six are the SDK's own values, `MacOSX.sdk/usr/include/sys/syscall.h` lines
        // 555/556 for the pair.
        assert_eq!(
            (SYS_BSDTHREAD_CREATE, SYS_BSDTHREAD_TERMINATE, SYS_BSDTHREAD_REGISTER, SYS_THREAD_SELFID,
             SYS_ULOCK_WAIT, SYS_ULOCK_WAKE),
            (360, 361, 366, 372, 515, 516)
        );

        // M18: the workqueue pair. Both are SDK values (`MacOSX.sdk/usr/include/sys/syscall.h`).
        // M14 measured BOTH as firing zero times from a pthread guest; M18's probe measured them
        // as STILL firing zero times from a libdispatch guest, because libdispatch dies before it
        // reaches them. They are pinned here before they have ever fired, so the number is right
        // the first time one does.
        assert_eq!((SYS_WORKQ_OPEN, SYS_WORKQ_KERNRETURN), (367, 368));
    }

    // M65: the socket calls' rows, exactly, and the calls that can wait on a socket.
    #[test]
    fn socket_calls_have_rows() {
        let row = |n: u64| arg_kinds(n).unwrap_or_else(|| panic!("syscall {n} has no row"));
        let kinds = |n: u64, want: &[ArgKind], fd: bool| {
            let r = row(n);
            assert_eq!(r.args, want, "syscall {n}");
            assert_eq!(matches!(r.ret, Ret::Fd), fd, "syscall {n}");
        };
        use ArgKind::*;
        kinds(SYS_BIND, &[Fd, Ptr, Scalar], false);
        kinds(SYS_LISTEN, &[Fd, Scalar], false);
        kinds(SYS_ACCEPT, &[Fd, Ptr, Ptr], true);
        kinds(SYS_ACCEPT_NOCANCEL, &[Fd, Ptr, Ptr], true);
        kinds(SYS_GETSOCKNAME, &[Fd, Ptr, Ptr], false);
        kinds(SYS_GETPEERNAME, &[Fd, Ptr, Ptr], false);
        kinds(SYS_GETSOCKOPT, &[Fd, Scalar, Scalar, Ptr, Ptr], false);
        kinds(SYS_SHUTDOWN, &[Fd, Scalar], false);
        assert_eq!((SYS_ACCEPT, SYS_GETPEERNAME, SYS_GETSOCKNAME, SYS_BIND), (30, 31, 32, 104));
        assert_eq!((SYS_LISTEN, SYS_GETSOCKOPT, SYS_SHUTDOWN, SYS_ACCEPT_NOCANCEL), (106, 118, 134, 404));
        for n in [30, 404, 3, 396, 29, 403, 4, 397] { assert!(is_socket_wait(n), "{n}"); }
        for n in [98, 104, 398] { assert!(!is_socket_wait(n), "{n}"); }
    }
}
