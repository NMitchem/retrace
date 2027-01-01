#[derive(Debug, Clone)]
pub struct Segment { pub vaddr: u64, pub data: Vec<u8>, pub memsz: usize, pub exec: bool }
#[derive(Debug, Clone)]
pub struct Loaded { pub segments: Vec<Segment>, pub entry: u64, pub dylinker: Option<String>, pub cpusubtype: u32 }

fn u32le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o+4].try_into().unwrap()) }

/// What `try_parse_macho` answers for a header whose load commands cannot be walked. A caller that must tell
/// that from the other refusals (`resolve`) compares against this constant, never against a copy of its text.
pub const MALFORMED: &str = "has load commands that cannot be walked (a size or offset outside the file)";

/// M50 (spec §3b, R2): the loaded image, or why `b` is not a program retrace can run, worded to
/// follow the file's path in the CLI's one line (`retrace: <path> <why>`).
pub fn try_parse_macho(b: &[u8]) -> Result<Loaded, String> {
    // A universal (fat) file is the normal shape for a macOS system binary and for dyld itself,
    // so pick the slice this machine would execute before reading a mach_header out of it. A thin
    // file passes through, and so does a non-Mach-O, which the magic check below rejects.
    let b = try_slice_native(b)?;
    if b.starts_with(b"#!") {
        return Err("is a script, not a Mach-O executable; record its interpreter, with the script as \
                    the interpreter's argument".into());
    }
    if b.len() < 32 || u32le(b, 0) != 0xfeed_facf {
        return Err("is not a Mach-O executable".into());
    }
    // mach_header_64: magic(0) cputype(4). A thin file of another architecture passed the magic
    // check before M50 and was loaded as arm64.
    match u32le(b, 4) {
        retrace_arch::CPU_TYPE_ARM64 => {}
        0x0100_0007 => return Err("is an x86_64 program, and retrace runs arm64 programs only".into()),
        t => return Err(format!("is a Mach-O for CPU type {t:#x}, and retrace runs arm64 programs only")),
    }
    // mach_header_64: magic(0) cputype(4) cpusubtype(8). The low 24 bits are the subtype proper;
    // the top 8 are capability bits (arm64e carries a ptrauth ABI version there). The box derives
    // the guest's PAC posture from this — macOS enables PAC per process, only for arm64e mains.
    let cpusubtype = u32le(b, 8);
    let ncmds = u32le(b, 16) as u64;
    let sizeofcmds = u32le(b, 20) as usize;
    // Final review part 2, I3: this runs on bytes a guest wrote (a program it execs) and on trace bytes, so
    // every read is bounds-checked and every sum checked. A command is at least 8 bytes, so `ncmds` is
    // bounded by `sizeofcmds`; a walk can neither run past the file nor loop on a zero `cmdsize`.
    let bad = || MALFORMED.to_string();
    let cmds_end = 32usize.checked_add(sizeofcmds).filter(|&e| e <= b.len()).ok_or_else(bad)?;
    if ncmds.checked_mul(8).is_none_or(|n| n > sizeofcmds as u64) { return Err(bad()); }
    let r32 = |o: Option<usize>| -> Result<u32, String> {
        let o = o.ok_or_else(bad)?;
        Ok(u32::from_le_bytes(b.get(o..o.checked_add(4).ok_or_else(bad)?).ok_or_else(bad)?.try_into().unwrap()))
    };
    let r64 = |o: Option<usize>| -> Result<u64, String> {
        let o = o.ok_or_else(bad)?;
        Ok(u64::from_le_bytes(b.get(o..o.checked_add(8).ok_or_else(bad)?).ok_or_else(bad)?.try_into().unwrap()))
    };
    let mut off = 32usize; // mach_header_64 is 32 bytes
    let mut segments = Vec::new();
    let mut text_vmaddr = 0u64;
    let mut text_fileoff = 0u64;
    let mut entry: Option<u64> = None;
    let mut dylinker: Option<String> = None;
    for _ in 0..ncmds {
        let cmd = r32(Some(off))?;
        let cmdsize = r32(off.checked_add(4))? as usize;
        let next = off.checked_add(cmdsize).filter(|&n| cmdsize >= 8 && n <= cmds_end).ok_or_else(bad)?;
        let at = |d: usize| off.checked_add(d);
        match cmd {
            0x19 => { // LC_SEGMENT_64
                if cmdsize < 72 { return Err(bad()); }
                let vmaddr = r64(at(24))?;
                let vmsize = r64(at(32))?;
                let fileoff = r64(at(40))?;
                let filesize = r64(at(48))?;
                let initprot = r32(at(60))?; // initprot (maxprot is off+56); VM_PROT_EXECUTE = 0x4
                let name = &b[off + 8..off + 24];
                if name.starts_with(b"__TEXT") { text_vmaddr = vmaddr; text_fileoff = fileoff; }
                if vmsize > 0 && name != b"__PAGEZERO\0\0\0\0\0\0" {
                    // No guest segment is larger than the 36-bit IPA space.
                    if vmsize >= 1 << 36 { return Err(bad()); }
                    let end = fileoff.checked_add(filesize).filter(|&e| e <= b.len() as u64).ok_or_else(bad)?;
                    segments.push(Segment { vaddr: vmaddr, memsz: vmsize as usize,
                        data: b[fileoff as usize..end as usize].to_vec(), exec: initprot & 0x4 != 0 });
                }
            }
            0x80000028 => { // LC_MAIN: entryoff is file offset from start of file
                if cmdsize < 24 { return Err(bad()); }
                let entryoff = r64(at(8))?;
                let rel = entryoff.checked_sub(text_fileoff).ok_or_else(bad)?;
                entry = Some(text_vmaddr.checked_add(rel).ok_or_else(bad)?);
            }
            0x5 => { // LC_UNIXTHREAD: arm64 thread state; PC is at a fixed offset
                // flavor(4) count(4) then 34 u64 GPRs; PC is register index 32.
                if cmdsize < 16 + 33 * 8 { return Err(bad()); }
                entry = Some(r64(at(16 + 32 * 8))?);
            }
            retrace_arch::LC_LOAD_DYLINKER => {
                // dylinker_command: cmd(4) cmdsize(4) name.offset(4) then the NUL-terminated path.
                let name_off = off.checked_add(r32(at(8))? as usize).filter(|&n| n < next).ok_or_else(bad)?;
                let nul = (name_off..next).find(|&i| b[i] == 0).unwrap_or(next);
                dylinker = Some(String::from_utf8_lossy(&b[name_off..nul]).into_owned());
            }
            _ => {}
        }
        off = next;
    }
    let entry = entry.ok_or("has no entry point (LC_MAIN or LC_UNIXTHREAD): it is a library or a \
                             bundle, not a program")?;
    Ok(Loaded { segments, entry, dylinker, cpusubtype })
}

/// `try_parse_macho` for the images retrace itself chose (dyld, a test's own guest), where a
/// failure is a retrace bug and stays a panic.
pub fn parse_macho(b: &[u8]) -> Loaded {
    try_parse_macho(b).unwrap_or_else(|why| panic!("parse_macho: the image {why}"))
}

/// True for a thin 64-bit Mach-O — the shape every slice picker passes through untouched.
fn is_thin(b: &[u8]) -> bool { u32::from_le_bytes(b[0..4].try_into().unwrap()) == 0xfeed_facf }

fn is_fat(b: &[u8]) -> bool {
    let m = u32::from_be_bytes(b[0..4].try_into().unwrap());
    m == retrace_arch::FAT_MAGIC || m == retrace_arch::FAT_MAGIC_64
}

/// The `CPU_TYPE_ARM64` slice whose cpusubtype (low 24 bits) is `want_sub`, or `None`.
///
/// Fat headers and their `fat_arch` tables are BIG-endian on disk — the one place in a Mach-O
/// where that is true. `fat_arch{,_64}.offset` sits at struct byte 8 in both layouts; only the
/// stride (20 vs 32) and the field width (u32 vs u64) differ.
fn fat_find(fat: &[u8], want_sub: u32) -> Option<&[u8]> {
    let be32 = |o: usize| u32::from_be_bytes(fat[o..o + 4].try_into().unwrap());
    let is64 = be32(0) == retrace_arch::FAT_MAGIC_64;
    let entry_sz = if is64 { 32usize } else { 20usize };
    (0..be32(4) as usize).find_map(|i| {
        let e = 8 + i * entry_sz;
        if be32(e) != retrace_arch::CPU_TYPE_ARM64 || be32(e + 4) & 0x00ff_ffff != want_sub {
            return None;
        }
        let (off, size) = if is64 {
            (u64::from_be_bytes(fat[e + 8..e + 16].try_into().unwrap()) as usize,
             u64::from_be_bytes(fat[e + 16..e + 24].try_into().unwrap()) as usize)
        } else {
            (be32(e + 8) as usize, be32(e + 12) as usize)
        };
        Some(&fat[off..off + size])
    })
}

pub fn slice_arm64e(fat: &[u8]) -> &[u8] {
    if is_thin(fat) { return fat; }
    assert!(is_fat(fat), "not a fat binary");
    fat_find(fat, retrace_arch::CPU_SUBTYPE_ARM64E).expect("no arm64e slice in fat binary")
}

/// The slice this machine would actually execute: arm64e if the file carries one, else plain
/// arm64. A thin Mach-O — and anything that is not a fat file at all — passes through unchanged,
/// so a caller never has to know which shape it holds. M50: Err, worded for the CLI's line, for a
/// file too short to hold a magic or a fat file with no arm64 slice.
///
/// The preference order is load-bearing, not cosmetic. `cpusubtype` is what `pac_posture` reads,
/// so taking the plain-arm64 slice of a file that carries both would run an arm64e guest with PAC
/// turned off — M7's wall, reached by a different road.
pub fn try_slice_native(fat: &[u8]) -> Result<&[u8], String> {
    if fat.len() < 8 { return Err("is empty or too short to be a Mach-O executable".into()); }
    if is_thin(fat) || !is_fat(fat) { return Ok(fat); }
    fat_find(fat, retrace_arch::CPU_SUBTYPE_ARM64E)
        .or_else(|| fat_find(fat, retrace_arch::CPU_SUBTYPE_ARM64_ALL))
        .ok_or_else(|| "is a universal binary with no arm64 slice, and retrace runs arm64 programs only".into())
}

/// M56 §3c: the `LC_UUID` of a thin `mach_header_64` and its load commands, or None when there is none or the
/// commands cannot be walked. Bounds-checked like `try_parse_macho`: it reads guest memory and files on disk.
pub fn macho_uuid(thin: &[u8]) -> Option<[u8; 16]> {
    let r32 = |o: usize| -> Option<u32> {
        Some(u32::from_le_bytes(thin.get(o..o.checked_add(4)?)?.try_into().ok()?))
    };
    if r32(0)? != 0xfeed_facf { return None; }
    let ncmds = r32(16)?;
    let end = 32usize.checked_add(r32(20)? as usize)?.min(thin.len());
    let mut off = 32usize;
    for _ in 0..ncmds {
        if off.checked_add(8)? > end { return None; }
        let (cmd, size) = (r32(off)?, r32(off + 4)? as usize);
        if size < 8 { return None; }
        if cmd == 0x1b { // LC_UUID: cmd, cmdsize, uuid[16]
            return thin.get(off + 8..off.checked_add(24)?).filter(|_| size >= 24 && off + size <= end)?.try_into().ok();
        }
        off = off.checked_add(size)?;
    }
    None
}

/// M56 §3c: the `LC_UUID` of the slice the loader would execute from `bytes` (`try_slice_native`).
pub fn file_uuid(bytes: &[u8]) -> Option<[u8; 16]> {
    macho_uuid(try_slice_native(bytes).ok()?)
}

pub fn slice_native(fat: &[u8]) -> &[u8] {
    try_slice_native(fat).unwrap_or_else(|why| panic!("slice_native: the image {why}"))
}

pub const HELLO: &str = concat!(env!("OUT_DIR"), "/hello");
/// M64: a getpid with x0 = 0xC112_3000, in HVF's SMCCC window.
pub const SMCCC: &str = concat!(env!("OUT_DIR"), "/smccc");
/// M64: access() and sigaltstack() on a pointer at 0x3C1000000.
pub const SMCCC_DYN: &str = concat!(env!("OUT_DIR"), "/smccc_dyn");
pub const STEPPY: &str = concat!(env!("OUT_DIR"), "/steppy");
pub const FILEIO: &str = concat!(env!("OUT_DIR"), "/fileio");
pub const FIXTURE: &str = concat!(env!("OUT_DIR"), "/fixture.txt");
/// M26: a guest whose one `read()` returns 96 KiB — more than `PTR_WINDOW_CAP` — so the record
/// side's diff window must cover what the kernel actually wrote, not a fixed 64 KiB.
pub const BIGREAD: &str = concat!(env!("OUT_DIR"), "/bigread");
/// The 96 KiB fixture `BIGREAD` reads: all `A`, final byte `Z`.
pub const BIGREAD_FIXTURE: &str = concat!(env!("OUT_DIR"), "/bigread_fixture.bin");
/// M30: writes 128 KiB of `'A'` to a FILE in ONE `write`, with x4 deliberately pointing 128 bytes
/// into that buffer. The guard-band canary's read-side hazard; see `asm/bigwrite.s`.
pub const BIGWRITE: &str = concat!(env!("OUT_DIR"), "/bigwrite");
/// The 128 KiB file `BIGWRITE` writes: every byte must come back `'A'`.
pub const BIGWRITE_OUT: &str = concat!(env!("OUT_DIR"), "/bigwrite_out.bin");
/// M28: a guest whose one `sysctl` fails (`ENOMEM`, undersized `oldp`). Built to measure whether the
/// kernel writes into a guest buffer on a FAILING syscall; M35 measured that it does (xnu writes
/// `*oldlenp` back on `ENOMEM`) and that this guest's replay diverged there on the pre-M35 tree —
/// `forward_and_diff`'s write capture and guard band now run on that path too.
pub const FAILSYSCTL: &str = concat!(env!("OUT_DIR"), "/failsysctl");
/// M35: a guest whose `sysctl(kern.proc.all)` fails `ENOMEM` after the kernel has copied one full
/// 648-byte `kinfo_proc` into its buffer, then writes that record's first 8 bytes to stdout —
/// the data half of the failing-syscall capture, visible as output.
pub const FAILPROC: &str = concat!(env!("OUT_DIR"), "/failproc");
/// M37: opens `/etc/hosts` and `lseek`s to offset `0x4000` = `TRAMPOLINE_IPA`, a mapped guest IPA
/// on every load path. The unit control for the §4b fix: `forward_and_diff` used to rewrite ANY
/// register holding a mapped IPA to a host pointer, this offset included, and `lseek` returned
/// the trampoline's host address; a `Scalar` position is forwarded verbatim now.
pub const SCALARPROBE: &str = concat!(env!("OUT_DIR"), "/scalarprobe");
/// A guest issuing a legal NULL-`oldp` `sysctl` and then one whose `*oldlenp` (1 TiB) is far
/// larger than any backing — the fixture for M29's `DerefU64` refusal.
pub const OLDLENSYSCTL: &str = concat!(env!("OUT_DIR"), "/oldlensysctl");
pub const MMAPGUEST: &str = concat!(env!("OUT_DIR"), "/mmapguest");
pub const UNALIGNED: &str = concat!(env!("OUT_DIR"), "/unaligned");
pub const PACGUEST: &str = concat!(env!("OUT_DIR"), "/pacguest");
pub const FAILSYS: &str = concat!(env!("OUT_DIR"), "/failsys");
/// M33: issues syscall 8 — the kernel's `nosys` slot — then exits 0. Proves the recorder refuses
/// to forward a syscall with no `arg_kinds` row, by name, before it ever reaches the host kernel.
pub const UNENUM: &str = concat!(env!("OUT_DIR"), "/unenum");
pub const REMAP: &str = concat!(env!("OUT_DIR"), "/remap");
pub const MMAPFILE: &str = concat!(env!("OUT_DIR"), "/mmapfile");
pub const MMAPFILE_FIXTURE: &str = concat!(env!("OUT_DIR"), "/mmapfile_fixture.txt");
pub const EXECMAP: &str = concat!(env!("OUT_DIR"), "/execmap");
pub const EXECMAP_FIXTURE: &str = concat!(env!("OUT_DIR"), "/execmap_fixture.bin");
pub const MACHMSG: &str = concat!(env!("OUT_DIR"), "/machmsg");
pub const HELLO_DYN: &str = concat!(env!("OUT_DIR"), "/hello_dyn");
pub const CRASHY: &str = concat!(env!("OUT_DIR"), "/crashy");

/// The M18 fast-follow crash fixture: threaded AND fatal. Main blocks in `pthread_join`, the child
/// runs and faults at `0x4000_DEAD_0000` with no handler installed, so the terminal `Event::Crash`
/// is tagged with the CHILD. Exists to exercise the one `verify_thread` site that had no fixture.
pub const CRASHTHREAD: &str = concat!(env!("OUT_DIR"), "/crashthread");
/// M12: catches SIGSEGV through Apple's real `_sigtramp` (libc's `sigaction()` installs its own
/// `sa_tramp`) — the only guest that exercises the trampoline that actually ships.
pub const SIGCATCH_DYN: &str = concat!(env!("OUT_DIR"), "/sigcatch_dyn");
pub const DYLD_PATH: &str = "/usr/lib/dyld";
pub const STRIP47: &str = concat!(env!("OUT_DIR"), "/strip47");
/// M44 B5: arm64e `_start -> f1 -> f2 -> f3`, each frame's LR PAC-signed, crashing in f3.
pub const BTCHAIN: &str = concat!(env!("OUT_DIR"), "/btchain");
pub const BFAMSTRIP: &str = concat!(env!("OUT_DIR"), "/bfamstrip");
pub const RESERVECOMMIT: &str = concat!(env!("OUT_DIR"), "/reservecommit");
pub const WILDSTORE: &str = concat!(env!("OUT_DIR"), "/wildstore");
pub const CARVEOUT: &str = concat!(env!("OUT_DIR"), "/carveout");
pub const SPINLOOP: &str = concat!(env!("OUT_DIR"), "/spinloop");
/// M67: two stores, a `gettimeofday`, and 600,000 instructions with no system call.
pub const LONGSPIN: &str = concat!(env!("OUT_DIR"), "/longspin");
pub const WATCHLOOP: &str = concat!(env!("OUT_DIR"), "/watchloop");
pub const WATCHSWEEP: &str = concat!(env!("OUT_DIR"), "/watchsweep");
pub const COPYCHAIN: &str = concat!(env!("OUT_DIR"), "/copychain");
pub const LLSC: &str = concat!(env!("OUT_DIR"), "/llsc");
/// M42 final-review F1: a load-exclusive left by a branch, then more than 16 instructions before a
/// breakpoint target. The witness for `run()`'s 16-step pair prologue; behaviour is `llsc_e2e`'s.
pub const LLSC_BOUND: &str = concat!(env!("OUT_DIR"), "/llscbound");
/// M43 §3i: a base-aliasing load-exclusive (window 1), then a pair on a read-only `__TEXT` word
/// whose recording ends in the store's permission fault (window 2). Behaviour is `llsc_e2e`'s.
pub const LLSC_EDGE: &str = concat!(env!("OUT_DIR"), "/llscedge");
pub const CRASH: &str = concat!(env!("OUT_DIR"), "/crash");
pub const CRASHJMP: &str = concat!(env!("OUT_DIR"), "/crashjmp");
pub const HELLO_RUST: &str = concat!(env!("OUT_DIR"), "/hello_rust");
pub const USRSTACK: &str = concat!(env!("OUT_DIR"), "/usrstack");
pub const FIXEDINNER: &str = concat!(env!("OUT_DIR"), "/fixedinner");
pub const WILDFIXED: &str = concat!(env!("OUT_DIR"), "/wildfixed");
pub const ARGV_ECHO: &str = concat!(env!("OUT_DIR"), "/argv_echo");
/// M63b: prints `child <mode>`, then exits 3, aborts or faults, for the child recorder's tests.
pub const CHILD_DYN: &str = concat!(env!("OUT_DIR"), "/child_dyn");
pub const APPLE_DYN: &str = concat!(env!("OUT_DIR"), "/apple_dyn");
pub const STDIO_DYN: &str = concat!(env!("OUT_DIR"), "/stdio_dyn");
pub const CLOSEFD_DYN: &str = concat!(env!("OUT_DIR"), "/closefd_dyn");
/// M10: opens, dups, closes and re-opens, printing each descriptor it is given — so the e2e can
/// assert the guest sees ITS OWN fd numbers (3, 4, …) rather than retrace's host ones (17+).
pub const FDTABLE_DYN: &str = concat!(env!("OUT_DIR"), "/fdtable_dyn");
/// M37: `dup2`s the console onto a high slot and a file onto the console, writing through each —
/// so the e2e can assert that an alias of stdout is still mirrored and a displaced stdout is not.
/// Takes the file path as `argv[1]`.
pub const DUP2_DYN: &str = concat!(env!("OUT_DIR"), "/dup2_dyn");
/// M38: `pipe()`, then a write into the write end and a read from the read end — prints
/// `pair=1\nlow=1\nbytes=pipe\n` when both ends are the guest's own adjacent numbers.
pub const PIPE_DYN: &str = concat!(env!("OUT_DIR"), "/pipe_dyn");
/// Shared file mappings (`c/sharedmap_dyn.c`).
pub const SHAREDMAP_DYN: &str = concat!(env!("OUT_DIR"), "/sharedmap_dyn");
/// M63: raw-`svc` `read`, `write`, `fcntl`, `close`, `dup2` and `F_DUPFD` with garbage in the upper half of each
/// descriptor register, on a pipe and on a regular file, printing each result. Takes a file path as `argv[1]`.
pub const FDWIDTH_DYN: &str = concat!(env!("OUT_DIR"), "/fdwidth_dyn");
/// M64: maps 4.25 GiB and touches every 16 KiB page, so the final snapshot passes 4 GiB. Prints `touched 278528`.
pub const BIGSNAP_DYN: &str = concat!(env!("OUT_DIR"), "/bigsnap_dyn");
/// M38: `fcntl(F_DUPFD, 10)` returns 10, writes through it reach the file, `F_DUPFD_CLOEXEC` on
/// stdout is a console alias. Takes the file path as `argv[1]`.
pub const DUPFD_DYN: &str = concat!(env!("OUT_DIR"), "/dupfd_dyn");
/// M38: `fstatat(AT_FDCWD, ".")` — prints `ok` when the sentinel passes through translation.
pub const ATFDCWD_DYN: &str = concat!(env!("OUT_DIR"), "/atfdcwd_dyn");
/// M54 t3: the exec fixture: stage 1 sets state and execs itself as stage 2, in the modes `execself_dyn.c`'s header lists.
pub const EXECSELF_DYN: &str = concat!(env!("OUT_DIR"), "/execself_dyn");
/// M54 t3: the image the exec fixtures replace themselves with; it prints its argv, `X`, descriptors and fd 5's pipe.
pub const EXEC_TARGET_DYN: &str = concat!(env!("OUT_DIR"), "/exec_target_dyn");
/// M54 t3: an x86_64-only program (`puts("x86")`): an exec of it is refused by name.
pub const EXEC_X86: &str = concat!(env!("OUT_DIR"), "/exec_x86");
/// M54 t3: tier-1 `fc_execve`: `execve(argv[1], {argv[1], "a b", ""}, environ + X=fc)`.
pub const FC_EXECVE: &str = concat!(env!("OUT_DIR"), "/fc_execve");
/// M54 t4: tier-1 `fc_spawn_exec`: SETEXEC `posix_spawn` of `argv[1]` with dup2/close actions, CLOEXEC_DEFAULT, inherit 0/1/2.
pub const FC_SPAWN_EXEC: &str = concat!(env!("OUT_DIR"), "/fc_spawn_exec");
/// M45: libdispatch's workqueue-kqueue init (`kevent_qos` 374), issued by hand after a
/// `dispatch_async`. `argv[1]` selects `straddle`, `flags` or `badptr`; see the source's header.
pub const KQINIT_DYN: &str = concat!(env!("OUT_DIR"), "/kqinit_dyn");
/// M46: `dispatch_after` on the synthetic clock. `argv[1]` selects `two`, `wall` or `clock`; see the
/// source's header.
pub const AFTER_DYN: &str = concat!(env!("OUT_DIR"), "/after_dyn");
/// M46: a repeating `DISPATCH_SOURCE_TYPE_TIMER` that ticks three times and cancels itself.
pub const TIMER_DYN: &str = concat!(env!("OUT_DIR"), "/timer_dyn");
/// M47: mkdir, chdir, link, rename and utimes under a directory the test names (spec §3f).
pub const FSOPS_DYN: &str = concat!(env!("OUT_DIR"), "/fsops_dyn");
/// M47: `madvise` by mode — `zero`, `reuse`, `bad` (spec §3f).
pub const MADV_DYN: &str = concat!(env!("OUT_DIR"), "/madv_dyn");
/// M48: a freestanding probe with no commpage: `mrs S3_6_C15_C1_5` must read 0, EL0 `ic ivau` must
/// run (SCTLR.UCI), and the `msr` must be refused by value (§11a item 8).
pub const SPRRPROBE: &str = concat!(env!("OUT_DIR"), "/sprrprobe");
/// M48: `MAP_JIT` write-protect by mode — `basic`, `v8`, `twothreads`, `fault` (spec §3h).
pub const JITWP_DYN: &str = concat!(env!("OUT_DIR"), "/jitwp_dyn");
/// M48: callee-saved `d8`-`d15` across a thread switch (`thread`) and a `sigreturn` (`signal`).
pub const SIMD_DYN: &str = concat!(env!("OUT_DIR"), "/simd_dyn");
/// M48: V8's aligned-reservation trim — a head and an unaligned-length tail munmapped (`trim`),
/// then the released parts touched (`head`, `tail`).
pub const TRIM_DYN: &str = concat!(env!("OUT_DIR"), "/trim_dyn");
/// M49: one fault per case — `null10`, `null0st`, `unmapped`, `garbage`, `call0`, `low8000`,
/// `low1g`, `tsd`, `thread1g`, `jump1g`, `jumpgone`, `deeprec` — with an optional handler, `h`, or
/// `a` on an alternate stack (spec §3d; see the source's header).
pub const FAULTCASE_DYN: &str = concat!(env!("OUT_DIR"), "/faultcase_dyn");
/// M48: the guest's own kqueues by mode — `probe`, `wake`, `timeout`, `tryselect`, `pipe`,
/// `oneshot`, `bad filter`, `bad notkq` (spec §3h; see the source's header).
pub const KQ_DYN: &str = concat!(env!("OUT_DIR"), "/kq_dyn");
/// M53 t3: a duplicated guest kqueue by mode — `shared`, `outlives`, `fdclose`, `mio` (see the
/// source's header).
pub const KQDUP_DYN: &str = concat!(env!("OUT_DIR"), "/kqdup_dyn");
/// M53 t4: poll, select and pselect over guest pipes by mode — `states`, `nval`, `sleep`, `cross`,
/// `timeout`, `select`, `pselect`, `pollfile`, `pselmask` (see the source's header).
pub const POLLSEL_DYN: &str = concat!(env!("OUT_DIR"), "/pollsel_dyn");
/// M53 t5: ITIMER_REAL, alarm, pause, sigsuspend and an interrupted sleep by mode — `pause`, `interval`,
/// `get`, `alarm`, `ignored`, `nohandler`, `target`, `suspend`, `pending`, `sleeper`, `masked`, `einval`,
/// `long`, `virtual` (see the source's header).
pub const ALARM_DYN: &str = concat!(env!("OUT_DIR"), "/alarm_dyn");
/// M55 t3: a signal to a thread blocked in a semaphore wait, `kevent`, a condition variable or a join, by
/// mode — `sem`, `semthread`, `semtimed`, `kevent`, `keventthread`, `cv`, `term`, `maskedsem`,
/// `maskedkevent` (see the source's header).
pub const SIGBLOCKED_DYN: &str = concat!(env!("OUT_DIR"), "/sigblocked_dyn");
/// M55 t1: a Unix stream socket pair by mode — `pair`, `flow`, `big`, `eof`, `level`, `poll`, `select`,
/// `dup2console`, `execeof`, `shapes`, `dgram`, `refusals <which>`, `worker` (see the source's header).
pub const SOCKPAIR_DYN: &str = concat!(env!("OUT_DIR"), "/sockpair_dyn");
/// M65: loopback TCP by mode: `selfpair`, `kq1`, `refused`, `addrinuse`, `wildcard4`, `wildcard6`, `v6`, `rst`,
/// `dropped`, `peek`, `sigpipe`, `sigpipe_nosig`, `writev`, `fill`, `fillv`, `setbuf`, `kqreset`, `backlog`, `udpbind`,
/// `unixbind`, `blocking`, `timeo`, `bigwrite`, `bigwritev`, `closemid`, `closewake`, `dupclose`, `accepttimeo`,
/// `parksig`, `shutrd`, `shutwake`, `ownshutrd`, `pretimeo`, and, with a peer program's path as the next argument,
/// `child`, `childspin`, `childtimer`, `kqout`, `kqwait`, `pollwait`, `ctimeout`; `twoaccept` and `handoff` take none
/// (see the source's header).
pub const TCP_DYN: &str = concat!(env!("OUT_DIR"), "/tcp_dyn");
/// M65 D9: bytes across a stream inside the program, or from outside it, for the debugger to follow: modes `tcp`,
/// `pair`, `pipe`, `bigtcp`, `relay` and `outside <peer>`.
pub const STREAM_DYN: &str = concat!(env!("OUT_DIR"), "/stream_dyn");
/// M65 D9: a Rust client asserting on bytes a server thread sent over TCP: modes `copy`, `computed`, `direct`,
/// `relay`, `table`, `strcopy`, `strcomputed` and `strtable` (see the source's header).
pub const TCPCHASE: &str = concat!(env!("OUT_DIR"), "/tcpchase");
/// M66: a Rust client asserting on a byte that `TCP_PEER_DYN` (its path the next argument) sent it, read with `read(2)`, so that `explain`
/// meets a read from another program's connection when the peer is a recorded child.
pub const OUTCHASE: &str = concat!(env!("OUT_DIR"), "/outchase");
/// M67: a client that starts a server (the same binary, `crosschase serve <role>`), talks to it over loopback and asserts on what it sent back, built
/// `-g`: modes `copystr`, `echo`, `sibling`, `second`, `pieces` and `killed` (see the source's header). Run under `record --children`, the server
/// is a program of its own, and `explain` follows a wrong value into its recording.
pub const CROSSCHASE: &str = concat!(env!("OUT_DIR"), "/crosschase");
/// M67: `CROSSCHASE` built `-g -O`, the code a release build runs.
pub const CROSSCHASE_O: &str = concat!(env!("OUT_DIR"), "/crosschase_o");
/// M67: `CROSSCHASE` built without `-g`.
pub const CROSSCHASE_S: &str = concat!(env!("OUT_DIR"), "/crosschase_s");
/// M67: `CROSSCHASE` built from a changed source: what a rebuild leaves at its path.
pub const CROSSCHASE_R: &str = concat!(env!("OUT_DIR"), "/crosschase_r");
/// M67: two statements, `// FIRST` and `// SECOND`, that write two neighbouring fields.
pub const SHAREDLINE: &str = concat!(env!("OUT_DIR"), "/sharedline");
/// M67: `SHAREDLINE` built `-g -O`, where one `stp` writes both fields.
pub const SHAREDLINE_O: &str = concat!(env!("OUT_DIR"), "/sharedline_o");
/// M70: functions that an optimised build puts into their callers, `-g`.
pub const INLINED: &str = concat!(env!("OUT_DIR"), "/inlined");
/// M70: `INLINED` built `-g -C opt-level=3`.
pub const INLINED_O: &str = concat!(env!("OUT_DIR"), "/inlined_o");
/// M67: the addresses of a failed assert's operands, built `-g`.
pub const OPERAND: &str = concat!(env!("OUT_DIR"), "/operand");
/// M69: failing asserts on values with parts, by mode (see the source's header), built `-g`.
pub const COMPOUND: &str = concat!(env!("OUT_DIR"), "/compound");
/// M69: the same built `-g -C opt-level=3`.
pub const COMPOUND_O: &str = concat!(env!("OUT_DIR"), "/compound_o");
/// M67: asserts under fat LTO, all `assert_eq!`.
pub const LTO: &str = concat!(env!("OUT_DIR"), "/lto");
/// M67: the same source with an `assert_ne!` alone.
pub const LTO_NE: &str = concat!(env!("OUT_DIR"), "/lto_ne");
/// M67: `OPERAND` built `-g -C opt-level=3`, which passes `assert_failed` only the addresses it does not know.
pub const OPERAND_O: &str = concat!(env!("OUT_DIR"), "/operand_o");
/// M67: a program whose failing assert is on a value whose past holds something `explain` does not follow, by mode (see the source's header).
pub const UNFOLLOWED: &str = concat!(env!("OUT_DIR"), "/unfollowed");
/// M67: `UNFOLLOWED` built `-g -O` and without the `cas` instructions.
pub const UNFOLLOWED_O: &str = concat!(env!("OUT_DIR"), "/unfollowed_o");
/// M67: a program whose failing assert is on a number that lies with others in one register or word, by mode and numbers (see the source's header), built
/// `-g`.
pub const BESIDE: &str = concat!(env!("OUT_DIR"), "/beside");
/// M67: `BESIDE` built `-g -C opt-level=3`.
pub const BESIDE_O: &str = concat!(env!("OUT_DIR"), "/beside_o");
/// M67: the two builds without line information.
pub const BESIDE_N: &str = concat!(env!("OUT_DIR"), "/beside_n");
pub const BESIDE_NO: &str = concat!(env!("OUT_DIR"), "/beside_no");
/// M67: a program whose failing assert is on a value that shares a register or a word with others, or that the code has at an address, by mode (see the
/// source's header), built `-g`.
pub const FIELDS: &str = concat!(env!("OUT_DIR"), "/fields");
/// M67: `FIELDS` built `-g -O`.
pub const FIELDS_O: &str = concat!(env!("OUT_DIR"), "/fields_o");
/// M67: a sum of two `u64` of which 4 bytes are kept (`rs/kept4.rs`), built `-g -O`.
pub const KEPT4_O: &str = concat!(env!("OUT_DIR"), "/kept4_o");
/// M67: a program whose failing assert is on a number that was cut out of another one, or changed above the bytes that hold it, by mode (see the source's header),
/// built `-g`.
pub const CUTS: &str = concat!(env!("OUT_DIR"), "/cuts");
/// M67: `CUTS` built `-g -O`.
pub const CUTS_O: &str = concat!(env!("OUT_DIR"), "/cuts_o");
/// M67: a number that one callee subtracted and another one masked (`rs/cutline.rs`), built `-g -O`.
pub const CUTLINE_O: &str = concat!(env!("OUT_DIR"), "/cutline_o");
/// M67: a program whose failing assert is on a number that was computed from numbers in a text, by mode (see the source's header), built `-g`.
pub const PARSED: &str = concat!(env!("OUT_DIR"), "/parsed");
/// M67: `PARSED` built `-g -O`.
pub const PARSED_O: &str = concat!(env!("OUT_DIR"), "/parsed_o");
/// M65: the process outside the program for `tcp_dyn`'s child modes.
pub const TCP_PEER_DYN: &str = concat!(env!("OUT_DIR"), "/tcp_peer_dyn");
/// M66: a program that waits on another program (`TCP_PEER_DYN`, its path the next argument), by mode: `ctlshape`, `pumpread`,
/// `fullwrite`, `twoaccept`, `rcvtimeo`, `timeobefore`, `peerclose`, `exitparked`, `sigparked`, `sendmsgfull` (see the source's header).
pub const OUTSIDE_DYN: &str = concat!(env!("OUT_DIR"), "/outside_dyn");
/// M55 t4: a blocking read or write on a guest pipe or socket that would wait for another thread, by mode:
/// `pipe`, `sock`, `pipewrite`, `sockwrite`, `nonblock`, `dontwait`, `fitswrite` (see the source's header).
pub const BLOCKIO_DYN: &str = concat!(env!("OUT_DIR"), "/blockio_dyn");
/// M55 t4: a write to a pipe with no reader, SIGPIPE at its default: ends with 141.
pub const FC_SIGPIPE: &str = concat!(env!("OUT_DIR"), "/fc_sigpipe");
/// M55 t4: std's `UnixStream::pair()`, nonblocking, a round trip, one end dropped.
pub const FC_RS_SOCKPAIR: &str = concat!(env!("OUT_DIR"), "/fc_rs_sockpair");
/// M55 t1 tier-1 `fc_sockpair`: a nonblocking pair, one message each way, a kqueue level wait, EOF.
pub const FC_SOCKPAIR: &str = concat!(env!("OUT_DIR"), "/fc_sockpair");
/// M52 §3i: main spins on a flag a created thread would set; natively it exits 0 at once, under
/// retrace's cooperative scheduler it never finishes (see the source's header).
pub const STALL_DYN: &str = concat!(env!("OUT_DIR"), "/stall_dyn");
/// M64: Quarantine's `getinfo_fd` and `setinfo_fd` probes, and `fcopyfile` onto an existing file.
pub const QTN_DYN: &str = concat!(env!("OUT_DIR"), "/qtn_dyn");
/// M64: `std::fs::copy` onto an existing file (a full-`std` Rust binary).
pub const FSCOPY: &str = concat!(env!("OUT_DIR"), "/fscopy");
pub const MANYTHREADS_DYN: &str = concat!(env!("OUT_DIR"), "/manythreads_dyn");
/// M62: a 200 ms time-bounded write+fsync loop; its round count is what the recorded clock keeps near native.
pub const CLOCKIO_DYN: &str = concat!(env!("OUT_DIR"), "/clockio_dyn");
/// M52 fast-follow: 1000 `gettimeofday` calls with the timeval on the stack, then `tvloop 1000`.
pub const TVLOOP_DYN: &str = concat!(env!("OUT_DIR"), "/tvloop_dyn");
/// M47: links `librpath_dyn.dylib` by `@rpath`, so it loads only if AMFI allows `@`-path expansion.
pub const RPATH_DYN: &str = concat!(env!("OUT_DIR"), "/rpath_dyn");
/// M49: a discarded-status exclusive pair with a trapped timebase read between its halves (spec
/// §3e), in this executable's own __TEXT (no arguments) or in `MRSPAIR_LIB`, dlopen'd by path
/// (`dlopen <path>`). Plus a retry-loop control, whose status is read.
pub const MRSPAIR_DYN: &str = concat!(env!("OUT_DIR"), "/mrspair_dyn");
/// M49: mrspair_dyn's pair in a dylib, for the exec-mmap staging site (X3).
pub const MRSPAIR_LIB: &str = concat!(env!("OUT_DIR"), "/mrspair_lib.dylib");
/// M47 (t0, after H7): `sandbox_container_path_for_pid` on its own pid — Sandbox's call 4.
pub const SBXPATH_DYN: &str = concat!(env!("OUT_DIR"), "/sbxpath_dyn");
/// M47 (t3b): the mach_vm_map alignment-mask guard: five 4 MiB ANYWHERE maps with mask `0x3fffff`, one per
/// route the box services (trap, MIG 4811, both reservation forms, a hinted one), each line saying
/// whether the answer was aligned. libmalloc's xzone allocator maps its segments this way.
pub const VMALIGN_DYN: &str = concat!(env!("OUT_DIR"), "/vmalign_dyn");
/// M52 §3b: FIXED Mach VM requests without `VM_FLAGS_OVERWRITE` — modes `cases`, `overwrite`, `windows`.
pub const VMFIXED_DYN: &str = concat!(env!("OUT_DIR"), "/vmfixed_dyn");
pub const IPA40_DYN: &str = concat!(env!("OUT_DIR"), "/ipa40_dyn");
/// M52 §3c: per-thread ids — modes `routes` (every answered route agrees, ids distinct and never reused),
/// `raw` (each id in decimal, pinned against the replay), `mutex` (recursive trylock EBUSY, errorcheck
/// relock EDEADLK) and `pidinfo` (PROC_PIDTHREADID64INFO, refused by value).
pub const TID_DYN: &str = concat!(env!("OUT_DIR"), "/tid_dyn");
/// M52 §3b: an xzone huge chunk grown by realloc — modes `page` and `grow`.
pub const HUGEREALLOC_DYN: &str = concat!(env!("OUT_DIR"), "/hugerealloc_dyn");
/// M57 t7: `mach_vm_reallocate` by mode (`inplace`, `blocked`, `shrink`, `unaligned`, `unmapped`, `fixed`, `zero_dst`).
pub const VMREALLOC_DYN: &str = concat!(env!("OUT_DIR"), "/vmrealloc_dyn");
/// M52 §3b: `mach_vm_copy` by case (`disjoint`, `overlap_fwd`, `overlap_back`, `unmapped_src`, `none_dst`,
/// `unaligned`, `zero`, `reserved`).
pub const VMCOPY_DYN: &str = concat!(env!("OUT_DIR"), "/vmcopy_dyn");
/// M59: xzone malloc's deferred-reclamation ring, driven by malloc: the first free descriptor, a churn
/// of large blocks, and the accounting trap.
pub const RECLAIM_DYN: &str = concat!(env!("OUT_DIR"), "/reclaim_dyn");
/// M59: the ring driven by hand through libsystem_kernel's reclaim API (run with `MallocSpaceEfficient=1`):
/// what a flush and a resize unmap, the cancel states, a full ring.
pub const RECLAIMAPI_DYN: &str = concat!(env!("OUT_DIR"), "/reclaimapi_dyn");
/// M52 §3b: a `Vec<u8>` grown to 24 MiB, then a thread spawned and joined.
pub const VECGROW: &str = concat!(env!("OUT_DIR"), "/vecgrow");
/// M47: `fork()` with `RLIMIT_NPROC` lowered to 1; prints the errno the fork failed with.
pub const FORKFAIL_DYN: &str = concat!(env!("OUT_DIR"), "/forkfail_dyn");
/// M48: psynch condition variables by mode — `pingpong`, `broadcast`, `timedout`, `timedsignal`,
/// `onens` and `mutex` (spec §3h, Ruling T5-a; see the source's header).
pub const CONDVAR_DYN: &str = concat!(env!("OUT_DIR"), "/condvar_dyn");
/// M52 §3f: contended `pthread_mutex`es by mode — `two`, `four`, `relock`, `recursive`, `errorcheck`, `cond`
/// and `fairshare` (see the source's header).
pub const MUTEX_DYN: &str = concat!(env!("OUT_DIR"), "/mutex_dyn");
/// M52 §3f: four `std::thread`s on one contended `std::mutex`.
pub const MUTEX_CPP: &str = concat!(env!("OUT_DIR"), "/mutex_cpp");
/// M49: sleep on the synthetic clock by mode — `sleep1`, `usleep`, `nanosleep_null`, `usleep1`,
/// `onens`, `raw`, `twosleepers`, `pollloop`, `pollzero`, `sleepwhilework`, `sigsleeper` and
/// `refuse <what>` (spec §3f, §4; see the source's header).
pub const SLEEP_DYN: &str = concat!(env!("OUT_DIR"), "/sleep_dyn");
/// M52: mach semaphores with a deadline and the kernel's count by mode — `timeout`, `signalled`,
/// `badnsec`, `count`, `initial`, `destroy` and `long` (spec §3d; see the source's header).
pub const SEMTIMED_DYN: &str = concat!(env!("OUT_DIR"), "/semtimed_dyn");
/// M52: yields and the polls that would spin by mode — `peer`, `sleeper`, `np`, `badopt`, `sempoll`
/// and `kqpoll` (spec §3e; see the source's header).
pub const YIELD_DYN: &str = concat!(env!("OUT_DIR"), "/yield_dyn");
/// M52 §3e: a full-`std` Rust binary whose child yields ten times then `park_timeout`s 20 ms while
/// main waits 60 s on a channel.
pub const YIELDSPIN: &str = concat!(env!("OUT_DIR"), "/yieldspin");
/// M52 §3h: a full-`std` Rust binary that reads `Instant::now()` 4 000 000 times and prints
/// `under_one_guest_second=<yes|no>` from its own first and last readings.
pub const CLOCKREADS: &str = concat!(env!("OUT_DIR"), "/clockreads");
/// M39: the rung-8 script and its data file. Python needs no compile step, so these are repo
/// paths, not `OUT_DIR` products (spec R1); the script finds `crash.json` beside itself.
pub const CRASH_PY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/py/crash.py");
pub const CRASH_JSON: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/py/crash.json");
/// M48 (spec §3g, D1): node's crash demo. `crash.js` reads `crash.json` beside it, computes the
/// target, has TurboFan compile a store of it synchronously (`--allow-natives-syntax`, R6), prints
/// the `CRASHJS` marker and loads through the pointer with the addon. node reads both at run time,
/// so these are repo paths, like `CRASH_PY`.
pub const CRASH_JS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/node/crash.js");
pub const CRASH_JS_JSON: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/node/crash.json");
/// M48: the demo's N-API addon (`node/crash_addon.c`). `build.rs` builds it only where
/// `/opt/homebrew/include/node/node_api.h` exists; elsewhere it is `None`, and `node_crash_e2e`
/// announces its skip.
pub const NODE_CRASH_ADDON: Option<&str> = option_env!("RETRACE_NODE_CRASH_ADDON");
/// M39 wall-1 guard: two shared, `FIXED|OVERWRITE` `mach_vm_remap`s (own text page, called
/// through the alias; `libffi-trampolines.dylib`'s `__TEXT`, compared through it) — the exact
/// shape `import ctypes` triggers via libffi, minus CPython. Also the native protections probe
/// (spec R7): run without retrace it prints the kernel's `cur`/`max` for the remap.
pub const VMREMAP_DYN: &str = concat!(env!("OUT_DIR"), "/vmremap_dyn");
pub const LONGJMP_DYN: &str = concat!(env!("OUT_DIR"), "/longjmp_dyn");
/// M37 (C1): closes fd 1 and fd 2, then writes to each — exits 0 only if both writes are EBADF,
/// so the rung helper's exit-0 demand carries the "a closed console slot is closed on both sides"
/// property and its stdout equality carries the mirror.
pub const CLOSEWRITE_DYN: &str = concat!(env!("OUT_DIR"), "/closewrite_dyn");
/// M37 fix wave (final review C1): `dup`s stdout and writes through the alias, then runs the
/// shell's save/restore-stdout idiom — so the e2e can assert that a `dup` alias is mirrored like a
/// `dup2` one and that a saved-and-restored stdout is still the console.
pub const DUPKIND_DYN: &str = concat!(env!("OUT_DIR"), "/dupkind_dyn");
/// M11 headline: a full-std Rust binary that `panic!()`s into `abort()`/SIGABRT (`-C panic=abort`).
pub const PANICKY: &str = concat!(env!("OUT_DIR"), "/panicky");
/// M12 headline: a stock full-`std` Rust binary that faults on a wild pointer, so libstd's own
/// SIGSEGV handler runs, resets to `SIG_DFL` and returns, and the re-executed store kills it.
pub const SEGVY: &str = concat!(env!("OUT_DIR"), "/segvy");
/// M11: `kill(getpid(), SIGABRT)` — the terminal raise mechanism.
pub const RAISE: &str = concat!(env!("OUT_DIR"), "/raise");
/// M11: `SIG_IGN` then raise then `write("ok\n")` — the non-terminal branch.
pub const SIGIGN: &str = concat!(env!("OUT_DIR"), "/sigign");
/// M11: `kill(1, SIGKILL)` — the safety boundary the recorder must refuse.
pub const KILLOTHER: &str = concat!(env!("OUT_DIR"), "/killother");

// M12 delivery fixtures. Each supplies its OWN trampoline, so they exercise retrace's entry
// contract directly rather than through libc's `_sigtramp`.
/// M12: validates every entry register retrace promises; a distinct exit code per failed check.
pub const SIGFRAME: &str = concat!(env!("OUT_DIR"), "/sigframe");
/// M12: faults, and the handler advances `__ss.__pc` past the store — so continuing at all proves
/// `sigreturn` restored MUTATED state rather than the state captured at delivery.
pub const SEGVCATCH: &str = concat!(env!("OUT_DIR"), "/segvcatch");
/// M12: `SA_ONSTACK` + `sigaltstack`; the handler checks its own `sp` is inside the alt stack.
pub const ALTSTACK: &str = concat!(env!("OUT_DIR"), "/altstack");
/// M12: the handler clobbers `v8`, so only a real vector restore lets this exit 0.
pub const VECSURVIVE: &str = concat!(env!("OUT_DIR"), "/vecsurvive");
/// M12: faults with `SIGSEGV` blocked — the fail-loud fixture; it never exits cleanly by design.
pub const BLOCKEDFAULT: &str = concat!(env!("OUT_DIR"), "/blockedfault");

/// M13 t7: mmaps RW, touches it (populates the TLB), `mprotect`s PROT_NONE, then stores again —
/// which must take a stage-1 permission fault. Exits 7 if the store wrongly succeeds.
pub const PROTNONE: &str = concat!(env!("OUT_DIR"), "/protnone");
/// M13 t7: the restore direction — PROT_NONE then back to RW, proving `unprotect`'s flush too.
pub const PROTRESTORE: &str = concat!(env!("OUT_DIR"), "/protrestore");
/// M13 t9: the `protnone` twin that protects through `mach_vm_protect` (svc −14) instead of
/// `mprotect` (74) — the dispatch arm that returned KERN_SUCCESS without touching the box.
pub const PROTNONE_MACH: &str = concat!(env!("OUT_DIR"), "/protnone_mach");
/// M13 t10: reserves PROT_NONE address space and `mprotect`s a page inside it that was never
/// committed — the fail-loud negative. The box must assert (no-access implies backed), not succeed.
pub const PROTRESERVE: &str = concat!(env!("OUT_DIR"), "/protreserve");
/// M13 t11 headline: a full-`std` Rust binary that `mprotect`s one of its own pages PROT_NONE and
/// stores through it — enforcement proved through real libc, real dyld and libstd's own handlers.
pub const PROTRUST: &str = concat!(env!("OUT_DIR"), "/protrust");
/// M14 t11 headline: a full-`std` Rust binary that `std::thread::spawn`s a child and `join`s it.
/// `joined 42` is the load-bearing output — it requires the child to have RUN on retrace's single
/// vCPU under the cooperative scheduler AND its return value to have crossed back through join.
pub const THREADRUST: &str = concat!(env!("OUT_DIR"), "/threadrust");
/// M15 t9 headline: the `threadrust` twin whose two threads write DIFFERENT static cells, so a
/// hardware watch on one and not the other makes thread attribution a claim that can be wrong.
pub const WATCHTHREAD: &str = concat!(env!("OUT_DIR"), "/watchthread");
/// M16 t5 headline: a full-`std` Rust binary whose MAIN thread `pthread_kill`s its CHILD by name
/// while the child is Runnable-but-not-current. Today retrace ignores the target port and
/// delivers to whoever is running (main); M16 fixes attribution so the child takes it instead.
pub const SIGTHREAD: &str = concat!(env!("OUT_DIR"), "/sigthread");
/// M16 t13, un-parked by M17: the guest for the `sigblocked_e2e` gate — three threads so that `b`
/// can signal `a` while `a` is genuinely BLOCKED in `__ulock_wait` (joining `b`), not merely
/// Runnable-and-never-run. The cooperative scheduler switches only on block or exit, so main can
/// never observe a blocked peer directly; a blocked joiner leaves its own joinee running instead.
pub const SIGBLOCKED: &str = concat!(env!("OUT_DIR"), "/sigblocked");
/// M13 t11: the recursion behind the PARKED `stackoverflow_rust_e2e` gate. Cannot strike libstd's
/// guard today — that guard sits 7.73 MiB below retrace's real stack bottom (M8 spec risk R3).
pub const OVERFLOW: &str = concat!(env!("OUT_DIR"), "/overflow");
pub const TLBIEXEC: &str = concat!(env!("OUT_DIR"), "/tlbiexec");
pub const TLBIEXEC_FIXTURE: &str = concat!(env!("OUT_DIR"), "/tlbiexec_fixture.bin");
/// M18 rung 5: a dynamically-linked C guest that `dispatch_async`es onto a global queue.
pub const DISPATCH_DYN: &str = concat!(env!("OUT_DIR"), "/dispatch_dyn");
// M49 (spec §3b): the first-contact corpus, tier 1. Each is a program a newcomer tries first;
// `firstcontact_e2e` pins what retrace does with each one. Sources in `c/`, `cpp/`, `rs/`, `swift/`.
/// A load at 0x10, a NULL struct-member read (F).
pub const FC_NULL_LOAD: &str = concat!(env!("OUT_DIR"), "/fc_null_load");
/// A store through NULL (F).
pub const FC_NULL_STORE: &str = concat!(env!("OUT_DIR"), "/fc_null_store");
/// A call through a NULL function pointer (F).
pub const FC_NULL_CALL: &str = concat!(env!("OUT_DIR"), "/fc_null_call");
/// A load from a page the program unmapped itself (F).
pub const FC_MUNMAPPED: &str = concat!(env!("OUT_DIR"), "/fc_munmapped");
/// A store to 0x8000, retrace's own L2 page table before M49 (F).
pub const FC_LOW_STORE: &str = concat!(env!("OUT_DIR"), "/fc_low_store");
/// Unbounded recursion into the main thread's guard page (F).
pub const FC_STACK_OVERFLOW: &str = concat!(env!("OUT_DIR"), "/fc_stack_overflow");
/// A write through a freed pointer, then a read of it.
pub const FC_UAF: &str = concat!(env!("OUT_DIR"), "/fc_uaf");
/// A failing `assert()`: SIGABRT, 134.
pub const FC_ASSERT: &str = concat!(env!("OUT_DIR"), "/fc_assert");
/// `sleep(1)` (S).
pub const FC_SLEEP: &str = concat!(env!("OUT_DIR"), "/fc_sleep");
/// `usleep(20000)` (S).
pub const FC_USLEEP: &str = concat!(env!("OUT_DIR"), "/fc_usleep");
/// `nanosleep(&30 ms, NULL)` (S).
pub const FC_NANOSLEEP: &str = concat!(env!("OUT_DIR"), "/fc_nanosleep");
/// A `pthread_mutex` held across a `pthread_join` while another thread contends for it.
pub const FC_MUTEX: &str = concat!(env!("OUT_DIR"), "/fc_mutex");
/// stdio file I/O on a `mkstemp` file.
pub const FC_FILEIO: &str = concat!(env!("OUT_DIR"), "/fc_fileio");
/// argv and `getenv("FC_ENV_PROBE")`.
pub const FC_ENV: &str = concat!(env!("OUT_DIR"), "/fc_env");
/// M51 (R8): `__builtin_trap()`; natively SIGTRAP (133) after one line.
pub const FC_C_TRAP: &str = concat!(env!("OUT_DIR"), "/fc_c_trap");
/// M51 (R8): a `signal()` handler raised twice; natively exits 0.
pub const FC_SIGNAL: &str = concat!(env!("OUT_DIR"), "/fc_signal");
/// M50 (spec §3f): one mode per newcomer-reachable wall, picked by argv[1] (see the source).
pub const CF_WALLS: &str = concat!(env!("OUT_DIR"), "/cf_walls");
/// The source of `CF_WALLS`, which cleanfail_e2e builds for x86_64 to test the arm64-only refusal.
pub const CF_WALLS_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/c/cf_walls.c");
/// M50 Review Focus 1: a Rust program that calls chroot(2) (M53 C1; it was fsync(2) until fsync got a row).
pub const CF_RS_CHROOT: &str = concat!(env!("OUT_DIR"), "/cf_rs_chroot");
/// M53 (spec §3b): the POSIX file and process calls, one mode each, picked by argv[1] (see the source).
pub const POSIX_DYN: &str = concat!(env!("OUT_DIR"), "/posix_dyn");
/// M53 (spec §3c): the iovec calls, one mode each, picked by argv[1] (see the source).
pub const IOVEC_DYN: &str = concat!(env!("OUT_DIR"), "/iovec_dyn");
/// M53: `posix_dyn`'s modes in sequence, one directory, as a first-contact C program.
pub const FC_POSIX: &str = concat!(env!("OUT_DIR"), "/fc_posix");
/// M53: `std::fs` end to end, as a first-contact Rust program.
pub const FC_RS_FS: &str = concat!(env!("OUT_DIR"), "/fc_rs_fs");
/// M54 t5: Rust's `Command::exec` through `PATH` misses, as a first-contact Rust program: a non-executable
/// match (EACCES) and a nonexistent directory come first, then the real target's directory, where the last
/// attempt succeeds. Its argument is the path of `EXEC_TARGET_DYN`.
pub const FC_RS_EXEC: &str = concat!(env!("OUT_DIR"), "/fc_rs_exec");
/// M51 (spec §3e): the output modes (see the source).
pub const FID_OUTPUT: &str = concat!(env!("OUT_DIR"), "/fid_output");
/// M51 (spec §3b): one trap per mode (see the source).
pub const FID_TRAPS: &str = concat!(env!("OUT_DIR"), "/fid_traps");
/// M51 (spec §3d): a fault whose handler's frame may not be pushable (see the source).
pub const FID_FRAMES: &str = concat!(env!("OUT_DIR"), "/fid_frames");
/// M51 (spec §3f): prints its environment (see the source).
pub const FID_ENV: &str = concat!(env!("OUT_DIR"), "/fid_env");
/// M51 (spec §3g): a `signal()` handler, signal 0 and `abort_with_payload` (see the source).
pub const FID_SIGNALS: &str = concat!(env!("OUT_DIR"), "/fid_signals");
/// M51 (spec §3h): a pointer the program could not pass natively (see the source).
pub const FID_BADPTR: &str = concat!(env!("OUT_DIR"), "/fid_badptr");
/// M51 (spec §3g): a program whose dylib is gone, which dyld ends through `abort_with_payload`.
pub const FID_MISSING: &str = concat!(env!("OUT_DIR"), "/fid_missing");
/// iostream hello.
pub const FC_CPP_HELLO: &str = concat!(env!("OUT_DIR"), "/fc_cpp_hello");
/// A C++ exception thrown and caught.
pub const FC_CPP_THROW: &str = concat!(env!("OUT_DIR"), "/fc_cpp_throw");
/// An uncaught C++ exception: `std::terminate`, SIGABRT, 134.
pub const FC_CPP_TERMINATE: &str = concat!(env!("OUT_DIR"), "/fc_cpp_terminate");
/// `std::thread` and `std::mutex`, joined.
pub const FC_CPP_THREAD: &str = concat!(env!("OUT_DIR"), "/fc_cpp_thread");
/// `std::this_thread::sleep_for(50 ms)` (S).
pub const FC_CPP_SLEEP: &str = concat!(env!("OUT_DIR"), "/fc_cpp_sleep");
/// A Rust `read_volatile` at 0x10, through libstd's SIGSEGV handler (F).
pub const FC_RS_NULL: &str = concat!(env!("OUT_DIR"), "/fc_rs_null");
/// `std::thread::sleep(50 ms)` (S).
pub const FC_RS_SLEEP: &str = concat!(env!("OUT_DIR"), "/fc_rs_sleep");
/// A `rustc --test` harness: three passing tests and one `should_panic`.
pub const FC_RS_TESTS: &str = concat!(env!("OUT_DIR"), "/fc_rs_tests");
/// A `rustc --test` harness with one failing test: exit 101.
pub const FC_RS_TESTS_FAIL: &str = concat!(env!("OUT_DIR"), "/fc_rs_tests_fail");
/// A `rustc --test` harness whose tests contend, wait, park, yield and read thread ids (M52).
pub const FC_RS_THREADS: &str = concat!(env!("OUT_DIR"), "/fc_rs_threads");
/// Swift hello. This and every `FC_SW_*` file exists only where `swiftc` ran (R11).
pub const FC_SW_HELLO: &str = concat!(env!("OUT_DIR"), "/fc_sw_hello");
/// A Swift error thrown and caught.
pub const FC_SW_THROW: &str = concat!(env!("OUT_DIR"), "/fc_sw_throw");
/// An array index out of range: a `brk` trap, SIGTRAP, 133.
pub const FC_SW_OOB: &str = concat!(env!("OUT_DIR"), "/fc_sw_oob");
/// A force-unwrap of nil: a `brk` trap, SIGTRAP, 133.
pub const FC_SW_UNWRAP: &str = concat!(env!("OUT_DIR"), "/fc_sw_unwrap");
/// Foundation's `Thread.sleep(forTimeInterval: 0.05)` (S).
pub const FC_SW_SLEEP: &str = concat!(env!("OUT_DIR"), "/fc_sw_sleep");
/// `DispatchQueue.async` onto a serial queue, then a `DispatchGroup` wait.
pub const FC_SW_GCD: &str = concat!(env!("OUT_DIR"), "/fc_sw_gcd");
/// async/await with a task group.
pub const FC_SW_ASYNC: &str = concat!(env!("OUT_DIR"), "/fc_sw_async");

#[cfg(test)]
mod tests {
    use super::*;
    /// M50 (spec §3b, R2): what the CLI refuses as bad input, each by name. Before M50 an empty file
    /// panicked slicing its magic, a script failed an assert, and a thin x86_64 Mach-O passed the
    /// magic check and was loaded as if it were arm64.
    #[test]
    fn a_file_retrace_cannot_run_is_refused_by_name() {
        assert_eq!(try_parse_macho(b"").unwrap_err(), "is empty or too short to be a Mach-O executable");
        assert!(try_parse_macho(b"#!/bin/sh\necho hi\n").unwrap_err().starts_with("is a script, not a Mach-O executable"));
        assert_eq!(try_parse_macho(b"just some text, long enough").unwrap_err(), "is not a Mach-O executable");
        let mut x86 = vec![0u8; 64];
        x86[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        x86[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
        assert_eq!(try_parse_macho(&x86).unwrap_err(), "is an x86_64 program, and retrace runs arm64 programs only");
        let mut fat = vec![0u8; 64]; // a universal header with one x86_64 slice
        fat[0..4].copy_from_slice(&retrace_arch::FAT_MAGIC.to_be_bytes());
        fat[4..8].copy_from_slice(&1u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_0007u32.to_be_bytes());
        assert_eq!(try_parse_macho(&fat).unwrap_err(),
            "is a universal binary with no arm64 slice, and retrace runs arm64 programs only");
        assert!(try_parse_macho(&std::fs::read(HELLO).unwrap()).is_ok(), "an arm64 program still loads");
    }
    #[test]
    fn parses_the_hello_guest() {
        let bytes = std::fs::read(HELLO).unwrap();
        let l = parse_macho(&bytes);
        assert!(!l.segments.is_empty(), "must find LC_SEGMENT_64");
        // entry must fall inside an executable segment's mapped range
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64),
                "entry 0x{:x} not inside any segment", l.entry);
        // __DATA must contain "hello\n" somewhere
        assert!(l.segments.iter().any(|s| s.data.windows(6).any(|w| w == b"hello\n")));
    }

    #[test]
    fn fileio_guest_parses() {
        let l = parse_macho(&std::fs::read(FILEIO).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
        assert_eq!(std::fs::read(FIXTURE).unwrap(), b"retrace-m1-fixture\n");
    }

    #[test]
    fn spinloop_guest_parses() {
        let l = parse_macho(&std::fs::read(SPINLOOP).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
        assert!(l.segments.iter().any(|s| s.data.windows(6).any(|w| w == b"spin!\n")));
    }

    #[test]
    fn watchloop_guest_parses() {
        let l = parse_macho(&std::fs::read(WATCHLOOP).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn copychain_guest_parses() {
        let l = parse_macho(&std::fs::read(COPYCHAIN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn watchsweep_guest_parses() {
        let l = parse_macho(&std::fs::read(WATCHSWEEP).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn dup2_guest_parses() {
        // M37: proves the build.rs wiring and the path constant; behaviour is dup2_e2e's.
        let l = parse_macho(&std::fs::read(DUP2_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn pipe_guest_parses() {
        // M38: proves the build.rs wiring and the path constant; behaviour is pipe_e2e's.
        let l = parse_macho(&std::fs::read(PIPE_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn dupfd_guest_parses() {
        // M38: proves the build.rs wiring and the path constant; behaviour is dupfd_e2e's.
        let l = parse_macho(&std::fs::read(DUPFD_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn crash_py_fixture_is_wired() {
        // M39: proves the two path constants point at the repo files and that the data file
        // carries the target the script computes (the tests assert 0x4000dead0000 by name).
        let py = std::fs::read_to_string(CRASH_PY).unwrap();
        assert!(py.contains("ctypes.cast(target"), "crash.py must cast the computed target");
        assert!(py.contains("CRASHPY cell="), "crash.py must print the M6-style marker");
        let json = std::fs::read_to_string(CRASH_JSON).unwrap();
        assert!(json.contains("\"scratch\"") && json.contains("\"0x400000000000\"")
                && json.contains("\"0xdead0000\""),
                "crash.json must carry base 0x400000000000 + offset 0xdead0000 under `scratch`");
    }

    /// One line past libtest's capture: `util::announce`'s body (CLAUDE.md, honest-gate rule 2).
    fn announce(line: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{line}");
    }

    #[test]
    fn node_crash_demo_is_wired() {
        // M48 Task 8: the repo paths point at the demo, the data file carries the target the tests
        // assert by name, and the addon constant is Some exactly when node's headers exist, so a
        // build that silently failed to make the addon cannot pass as a machine without node.
        let js = std::fs::read_to_string(CRASH_JS).unwrap();
        assert!(js.contains("%OptimizeFunctionOnNextCall(store)"), "crash.js must force TurboFan on `store` (R6)");
        assert!(js.contains("CRASHJS cell="), "crash.js must print the M6-style marker");
        assert!(js.contains("'crash.json'"), "crash.js must read the data file beside it");
        let json = std::fs::read_to_string(CRASH_JS_JSON).unwrap();
        assert!(json.contains("\"0x400000000000\"") && json.contains("\"0xdead0000\""),
                "crash.json must carry base 0x400000000000 + offset 0xdead0000");
        let napi = std::path::Path::new("/opt/homebrew/include/node/node_api.h").exists();
        match NODE_CRASH_ADDON {
            Some(p) => {
                assert!(napi, "an addon was built though node_api.h is missing");
                let b = std::fs::read(p).unwrap();
                // mach_header_64: MH_MAGIC_64, CPU_TYPE_ARM64, and filetype MH_BUNDLE (8).
                assert_eq!(b[0..4], 0xfeed_facfu32.to_le_bytes(), "{p} is not a 64-bit Mach-O");
                assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), 0x0100_000c, "{p} is not arm64");
                assert_eq!(u32::from_le_bytes(b[12..16].try_into().unwrap()), 8, "{p} is not a bundle");
            }
            None => {
                assert!(!napi, "node_api.h exists but build.rs built no addon");
                announce("SKIPPED node_crash_demo_is_wired's addon half: /opt/homebrew/include/node/node_api.h \
                          not found (`brew install node`). The addon was NOT checked.");
            }
        }
    }

    #[test]
    fn vmremap_guest_parses() {
        // M39: proves the build.rs wiring and the path constant; behaviour is vmremap_e2e's.
        let l = parse_macho(&std::fs::read(VMREMAP_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn atfdcwd_guest_parses() {
        // M38: proves the build.rs wiring and the path constant; behaviour is atfdcwd_e2e's.
        let l = parse_macho(&std::fs::read(ATFDCWD_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn kqinit_guest_parses() {
        // M45: proves the build.rs wiring and the path constant; behaviour is kqinit_e2e's.
        let l = parse_macho(&std::fs::read(KQINIT_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn after_guest_parses() {
        // M46: proves the build.rs wiring and the path constant; behaviour is gcdtimer_e2e's.
        let l = parse_macho(&std::fs::read(AFTER_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn timer_guest_parses() {
        // M46: proves the build.rs wiring and the path constant; behaviour is gcdtimer_e2e's.
        let l = parse_macho(&std::fs::read(TIMER_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn fsops_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is gitprims_e2e's.
        let l = parse_macho(&std::fs::read(FSOPS_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn madv_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is gitprims_e2e's.
        let l = parse_macho(&std::fs::read(MADV_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn simd_dyn_guest_parses() {
        // M48: proves the build.rs wiring and the path constant; behaviour is simd_e2e's.
        let l = parse_macho(&std::fs::read(SIMD_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn trim_dyn_guest_parses() {
        // M48: proves the build.rs wiring and the path constant; behaviour is trim_e2e's.
        let l = parse_macho(&std::fs::read(TRIM_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn faultcase_dyn_guest_parses() {
        // M49: proves the build.rs wiring and the path constant; behaviour is nullfault_e2e's.
        let l = parse_macho(&std::fs::read(FAULTCASE_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn kq_dyn_guest_parses() {
        // M48: proves the build.rs wiring and the path constant; behaviour is kq_e2e's.
        let l = parse_macho(&std::fs::read(KQ_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn sigblocked_dyn_guest_parses() {
        // M55 t3: proves the build.rs wiring and the path constant; behaviour is sigblocked_e2e's.
        let l = parse_macho(&std::fs::read(SIGBLOCKED_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn alarm_dyn_guest_parses() {
        // M53 t5: proves the build.rs wiring and the path constant; behaviour is alarm_e2e's.
        let l = parse_macho(&std::fs::read(ALARM_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn pollsel_dyn_guest_parses() {
        // M53 t4: proves the build.rs wiring and the path constant; behaviour is pollsel_e2e's.
        let l = parse_macho(&std::fs::read(POLLSEL_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn kqdup_dyn_guest_parses() {
        // M53 t3: proves the build.rs wiring and the path constant; behaviour is kqdup_e2e's.
        let l = parse_macho(&std::fs::read(KQDUP_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn stall_dyn_guest_parses() {
        // M52: proves the build.rs wiring and the path constant; behaviour is stall_e2e's.
        let l = parse_macho(&std::fs::read(STALL_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn tvloop_dyn_guest_parses() {
        // M52 fast-follow: proves the build.rs wiring and the path constant; behaviour is windiff_e2e's.
        let l = parse_macho(&std::fs::read(TVLOOP_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn rpath_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is gitprims_e2e's.
        let l = parse_macho(&std::fs::read(RPATH_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn mrspair_guests_parse_and_carry_the_pinned_pairs() {
        // M49: proves the build.rs wiring, the path constants, and that clang kept the registers
        // the fixtures pin, so xrewrite_e2e can find each pair by its words. A dylib has no entry
        // point for parse_macho, so the library is searched as raw bytes. Behaviour is
        // xrewrite_e2e's.
        let bytes = |w: [u32; 4]| -> Vec<u8> { w.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let pair = bytes([0x885f_7d2a, 0xd53b_e04b, 0x3500_004a, 0x881f_7d20]);
        let retry = bytes([0x885f_7d2a, 0xd53b_e04b, 0x1100_054a, 0x880c_7d2a]);
        let l = parse_macho(&std::fs::read(MRSPAIR_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
        let text = |n: &[u8]| l.segments.iter().filter(|s| s.exec).any(|s| s.data.windows(n.len()).any(|w| w == n));
        assert!(text(&pair) && text(&retry), "mrspair_dyn's __TEXT carries both pinned sequences");
        let lib = std::fs::read(MRSPAIR_LIB).unwrap();
        assert!(lib.windows(pair.len()).any(|w| w == pair), "mrspair_lib carries the pinned pair");
    }

    #[test]
    fn sbxpath_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is gitprims_e2e's.
        let l = parse_macho(&std::fs::read(SBXPATH_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn vmalign_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is vmalign_e2e's.
        let l = parse_macho(&std::fs::read(VMALIGN_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn forkfail_guest_parses() {
        // M47: proves the build.rs wiring and the path constant; behaviour is gitprims_e2e's.
        let l = parse_macho(&std::fs::read(FORKFAIL_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn condvar_dyn_guest_parses() {
        // M48: proves the build.rs wiring and the path constant; behaviour is condvar_e2e's.
        let l = parse_macho(&std::fs::read(CONDVAR_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn sleep_dyn_guest_parses() {
        // M49: proves the build.rs wiring and the path constant; behaviour is sleep_e2e's.
        let l = parse_macho(&std::fs::read(SLEEP_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn sprrprobe_guest_parses_and_carries_both_sprr_encodings() {
        // M48: proves the build.rs wiring and the path constant, and pins retrace-arch's SPRR
        // decode to clang's own words: the probe opens with `mrs x0, S3_6_C15_C1_5` and holds one
        // `msr S3_6_C15_C1_5, x1` and one `ic ivau, x3`. Behaviour is jitwp_e2e's.
        let l = parse_macho(&std::fs::read(SPRRPROBE).unwrap());
        let seg = l.segments.iter().find(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64)
            .expect("the entry lies inside a segment");
        let words: Vec<u32> = seg.data[(l.entry - seg.vaddr) as usize..].chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
        use retrace_arch::{decode_sprr_access, SprrAccess};
        assert_eq!(decode_sprr_access(words[0]), Some(SprrAccess::Read { rt: 0 }), "{:#010x}", words[0]);
        assert_eq!(words.iter().filter(|&&w| decode_sprr_access(w) == Some(SprrAccess::Write { rt: 1 })).count(), 1,
            "exactly one msr S3_6_C15_C1_5, x1");
        assert!(words.contains(&0xd50b_7523), "the probe's ic ivau, x3 (nodeshapes.rs's neighbour word)");
    }

    #[test]
    fn jitwp_guest_parses() {
        // M48: proves the build.rs wiring and the path constant; behaviour is jitwp_e2e's.
        let l = parse_macho(&std::fs::read(JITWP_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
    }

    #[test]
    fn dupkind_guest_parses() {
        // M37 fix wave: proves the build.rs wiring and the path constant; behaviour is dupkind_e2e's.
        let l = parse_macho(&std::fs::read(DUPKIND_DYN).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
        assert!(l.segments.iter().any(|s| s.data.windows(9).any(|w| w == b"/dev/null")));
    }

    #[test]
    fn scalarprobe_guest_parses() {
        // M37: proves the build.rs wiring and the path constant; behaviour is scalarprobe.rs's.
        let l = parse_macho(&std::fs::read(SCALARPROBE).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64));
        assert!(l.segments.iter().any(|s| s.data.windows(10).any(|w| w == b"/etc/hosts")));
    }

    #[test]
    fn parse_macho_surfaces_cpusubtype() {
        // The guest's PAC posture is derived from this field (M7 t6): macOS enables PAC per process
        // only for arm64e main executables. Every guest this repo builds is plain arm64.
        let l = parse_macho(&std::fs::read(HELLO_RUST).unwrap());
        assert_eq!(l.cpusubtype & 0x00ff_ffff, 0,
                   "hello_rust must be retrace_arch::CPU_SUBTYPE_ARM64_ALL, got {:#x}", l.cpusubtype);
        assert_ne!(l.cpusubtype & 0x00ff_ffff, retrace_arch::CPU_SUBTYPE_ARM64E,
                   "hello_rust is not arm64e — the ladder's premise is self-built arm64 binaries");
    }

    #[test]
    fn first_contact_fixtures_are_built() {
        // M49 Task 1: proves the build.rs wiring and the path constants; behaviour is
        // firstcontact_e2e's. Every fixture is a plain-arm64 executable that loads through real
        // dyld; the Swift ones exist exactly where swiftc runs (R11).
        let built = |p: &str| {
            let l = parse_macho(&std::fs::read(p).unwrap_or_else(|e| panic!("{p}: {e}")));
            assert_eq!(l.dylinker.as_deref(), Some(DYLD_PATH), "{p} must load through real dyld");
            assert_eq!(l.cpusubtype & 0x00ff_ffff, retrace_arch::CPU_SUBTYPE_ARM64_ALL, "{p} must be plain arm64");
        };
        for p in [FC_NULL_LOAD, FC_NULL_STORE, FC_NULL_CALL, FC_MUNMAPPED, FC_LOW_STORE, FC_STACK_OVERFLOW,
                  FC_UAF, FC_ASSERT, FC_SLEEP, FC_USLEEP, FC_NANOSLEEP, FC_MUTEX, FC_FILEIO, FC_ENV, FC_C_TRAP, FC_SIGNAL,
                  FC_CPP_HELLO, FC_CPP_THROW, FC_CPP_TERMINATE, FC_CPP_THREAD, FC_CPP_SLEEP,
                  FC_RS_NULL, FC_RS_SLEEP, FC_RS_TESTS, FC_RS_TESTS_FAIL, FC_RS_THREADS] {
            built(p);
        }
        let swift = [FC_SW_HELLO, FC_SW_THROW, FC_SW_OOB, FC_SW_UNWRAP, FC_SW_SLEEP, FC_SW_GCD, FC_SW_ASYNC];
        if std::process::Command::new("swiftc").arg("--version").output().is_ok_and(|o| o.status.success()) {
            for p in swift { built(p); }
        } else {
            announce("SKIPPED first_contact_fixtures_are_built's Swift half: `swiftc --version` did not \
                      run, so build.rs built no Swift fixture. The Swift fixtures were NOT checked.");
        }
    }

    #[test]
    fn hello_rust_guest_parses() {
        let l = parse_macho(&std::fs::read(HELLO_RUST).unwrap());
        assert!(l.segments.iter().any(|s| l.entry >= s.vaddr && l.entry < s.vaddr + s.memsz as u64),
                "entry 0x{:x} not inside any segment", l.entry);
        // Rung 1's whole premise is a real dynamic binary through the real dynamic linker.
        assert_eq!(l.dylinker.as_deref(), Some("/usr/lib/dyld"),
                   "hello_rust must be dynamically linked through real dyld");
    }
}

#[cfg(test)]
mod fat_tests {
    use super::*;

    const CPU_TYPE_X86_64: u32 = 0x0100_0007;

    /// Build a `FAT_MAGIC` (32-bit) universal wrapper around `slices`, laid out the way `lipo`
    /// lays one out: a big-endian header, a `fat_arch[]` table, then each slice padded to its
    /// 2^14 alignment. Synthetic because no Apple binary carries the arm64e+arm64 pair the
    /// preference rule below turns on, so only a fixture can exercise it.
    fn fat_wrap(slices: &[(u32, u32, &[u8])]) -> Vec<u8> {
        let n = slices.len();
        let mut hdr = Vec::new();
        hdr.extend_from_slice(&retrace_arch::FAT_MAGIC.to_be_bytes());
        hdr.extend_from_slice(&(n as u32).to_be_bytes());
        let align = 0x4000usize;
        let mut off = (8 + n * 20 + align - 1) & !(align - 1);
        let mut offs = Vec::new();
        for (ct, cs, b) in slices {
            hdr.extend_from_slice(&ct.to_be_bytes());
            hdr.extend_from_slice(&cs.to_be_bytes());
            hdr.extend_from_slice(&(off as u32).to_be_bytes());
            hdr.extend_from_slice(&(b.len() as u32).to_be_bytes());
            hdr.extend_from_slice(&14u32.to_be_bytes()); // align = 2^14
            offs.push(off);
            off = (off + b.len() + align - 1) & !(align - 1);
        }
        let mut out = hdr;
        for (i, (_, _, b)) in slices.iter().enumerate() {
            out.resize(offs[i], 0);
            out.extend_from_slice(b);
        }
        out
    }

    #[test]
    fn parse_macho_accepts_a_fat_binary() {
        // Every macOS system binary — and /usr/lib/dyld itself — ships universal (x86_64 +
        // arm64e). Parsing one must select the arm64e slice rather than reject the fat header,
        // and must land on exactly what explicit slicing already produces.
        let bytes = std::fs::read(DYLD_PATH).unwrap();
        assert_ne!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0xfeed_facf,
                   "{DYLD_PATH} is thin on this machine, so this test proves nothing");
        let via_fat = parse_macho(&bytes);
        let via_slice = parse_macho(slice_arm64e(&bytes));
        assert_eq!(via_fat.entry, via_slice.entry, "fat parse must reach the same entry");
        assert_eq!(via_fat.cpusubtype, via_slice.cpusubtype);
        assert_eq!(via_fat.segments.len(), via_slice.segments.len());
    }

    #[test]
    fn fat_parse_prefers_arm64e_over_plain_arm64() {
        // The subtype chosen here is what `pac_posture` reads, so picking the plain-arm64 slice
        // of a dual binary would silently run an arm64e guest with PAC OFF — M7's wall, back
        // again by a different route. arm64 is listed FIRST so a first-match loop picks wrong.
        let hello = std::fs::read(HELLO).unwrap();
        let mut e = hello.clone();
        e[8..12].copy_from_slice(&retrace_arch::CPU_SUBTYPE_ARM64E.to_le_bytes());
        let fat = fat_wrap(&[
            (retrace_arch::CPU_TYPE_ARM64, retrace_arch::CPU_SUBTYPE_ARM64_ALL, &hello),
            (retrace_arch::CPU_TYPE_ARM64, retrace_arch::CPU_SUBTYPE_ARM64E, &e),
        ]);
        assert_eq!(parse_macho(&fat).cpusubtype & 0x00ff_ffff, retrace_arch::CPU_SUBTYPE_ARM64E,
                   "a fat binary carrying both arm64 slices must yield the arm64e one");
    }

    #[test]
    fn fat_parse_falls_back_to_plain_arm64() {
        // The Homebrew universal shape: x86_64 + arm64, no arm64e. `slice_arm64e` panics on
        // this file; parsing must not.
        let hello = std::fs::read(HELLO).unwrap();
        let fat = fat_wrap(&[
            (CPU_TYPE_X86_64, 3, &[0u8; 64][..]),
            (retrace_arch::CPU_TYPE_ARM64, retrace_arch::CPU_SUBTYPE_ARM64_ALL, &hello),
        ]);
        assert_eq!(parse_macho(&fat).cpusubtype & 0x00ff_ffff, retrace_arch::CPU_SUBTYPE_ARM64_ALL,
                   "an x86_64+arm64 universal must yield the plain-arm64 slice");
    }

    // Final review part 2, I3: a header whose load commands cannot be walked is an `Err`, never a panic or a loop.
    /// A thin arm64 `MH_EXECUTE` header over `cmds`, with the counts a caller names.
    pub fn macho_with(ncmds: u32, sizeofcmds: u32, cmds: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        for w in [0xfeed_facfu32, retrace_arch::CPU_TYPE_ARM64, 0, 2, ncmds, sizeofcmds, 0, 0] { b.extend_from_slice(&w.to_le_bytes()); }
        b.extend_from_slice(cmds);
        b
    }
    fn segment(name: &[u8], vmaddr: u64, vmsize: u64, fileoff: u64, filesize: u64) -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(&0x19u32.to_le_bytes());
        c.extend_from_slice(&72u32.to_le_bytes());
        let mut n = [0u8; 16]; n[..name.len()].copy_from_slice(name);
        c.extend_from_slice(&n);
        for q in [vmaddr, vmsize, fileoff, filesize] { c.extend_from_slice(&q.to_le_bytes()); }
        c.extend_from_slice(&[0u8; 16]); // maxprot, initprot, nsects, flags
        c
    }
    /// Every shape the review named, as (what, bytes).
    pub fn malformed_machos() -> Vec<(&'static str, Vec<u8>)> {
        let mut main = Vec::new();
        for w in [0x8000_0028u32, 24] { main.extend_from_slice(&w.to_le_bytes()); }
        main.extend_from_slice(&0x100u64.to_le_bytes());
        main.extend_from_slice(&0u64.to_le_bytes());
        let mut below = segment(b"__TEXT", 0x1_0000_0000, 0x4000, 0x4000, 0);
        below.extend_from_slice(&main);
        vec![
            ("32-byte header, ncmds 1, no command bytes", macho_with(1, 8, &[])),
            ("cmdsize 0", macho_with(1, 8, &[0x19, 0, 0, 0, 0, 0, 0, 0])),
            ("cmdsize past the end", macho_with(1, 8, &[0x19, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f])),
            ("huge ncmds", macho_with(u32::MAX, 8, &[0x19, 0, 0, 0, 0, 0, 0, 0])),
            ("sizeofcmds past the file", macho_with(1, 0x1000, &[0x19, 0, 0, 0, 8, 0, 0, 0])),
            ("LC_MAIN entryoff below __TEXT's fileoff", macho_with(2, below.len() as u32, &below)),
            ("a segment with vmsize u64::MAX", macho_with(1, 72, &segment(b"__DATA", 0x1_0000_4000, u64::MAX, 0, 0))),
            ("a segment's file range past the file", macho_with(1, 72, &segment(b"__DATA", 0x1_0000_4000, 0x4000, u64::MAX - 1, 8))),
        ]
    }

    #[test]
    fn a_malformed_load_command_walk_is_an_error_and_never_a_panic() {
        for (what, bytes) in malformed_machos() {
            let r = try_parse_macho(&bytes);
            assert!(r.is_err(), "{what}: parsed as {r:?}");
        }
        for (what, bytes) in malformed_machos() {
            // Every truncation of a real one is an Err or an Ok, and never a panic.
            let _ = (what, try_parse_macho(&bytes[..bytes.len().saturating_sub(1)]));
        }
        let real = std::fs::read(HELLO_DYN).unwrap();
        for cut in [32, 33, 40, 100, 400, 1000] {
            let _ = try_parse_macho(&real[..cut.min(real.len())]);
        }
        assert_eq!(try_parse_macho(&macho_with(1, 8, &[])).unwrap_err(), MALFORMED);
    }
}
/// M54 t2: a `posix_spawn` of a real child (`/bin/echo`), which is a ProcessCreation wall.
pub const FC_SPAWN_CHILD: &str = concat!(env!("OUT_DIR"), "/fc_spawn_child");
/// M63: a recorded program starts children (modes by argv[1]); each child appends to `$SPAWN_MARK`.
pub const SPAWN_DYN: &str = concat!(env!("OUT_DIR"), "/spawn_dyn");

#[cfg(test)]
mod uuid_tests {
    use super::*;

    /// One line past libtest's capture, as in the other test modules here.
    fn announce(line: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{line}");
    }

    fn otool_uuid(path: &str) -> Option<String> {
        let out = std::process::Command::new("otool").args(["-l", path]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().find_map(|l| l.trim().strip_prefix("uuid ").map(str::to_owned))
    }

    #[test]
    fn macho_uuid_equals_otool() {
        let Some(want) = otool_uuid(CRASHY) else {
            announce("SKIPPED macho_uuid_equals_otool: otool is not available");
            return;
        };
        let bytes = std::fs::read(CRASHY).unwrap();
        let u = file_uuid(&bytes).expect("crashy has an LC_UUID");
        let h: String = u.iter().map(|b| format!("{b:02X}")).collect();
        let got = format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]);
        assert_eq!(got, want);
    }

    #[test]
    fn a_truncated_header_has_no_uuid() {
        let bytes = std::fs::read(CRASHY).unwrap();
        let thin = try_slice_native(&bytes).unwrap();
        assert!(macho_uuid(thin).is_some());
        assert_eq!(macho_uuid(&thin[..20]), None);
        assert_eq!(macho_uuid(&thin[..40]), None);
        assert_eq!(macho_uuid(&[]), None);
    }
}
