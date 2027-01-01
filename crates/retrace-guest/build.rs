use std::process::Command;
fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let src = format!("{}/asm/hello.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/hello");
    println!("cargo:rerun-if-changed={src}");
    // -static (not -no_pie): the macOS 26 linker rejects a -nostdlib dynamic
    // executable ("must link with libSystem.dylib") regardless of -no_pie,
    // which is itself deprecated/ignored on arm64. -static sidesteps dyld
    // entirely, which is what we want anyway: retrace maps each LC_SEGMENT_64
    // at its linked vmaddr itself, so PIE-ness was never load-bearing here.
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang");
    assert!(status.success(), "guest assembly failed");

    // smccc: a getpid whose x0 is in HVF's SMCCC window (M64). Same recipe as hello.
    let src = format!("{}/asm/smccc.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/smccc");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang smccc");
    assert!(status.success(), "smccc guest assembly failed");

    // smccc_dyn: access() and sigaltstack() on a pointer at 0x3C1000000 (M64); the address is above 4 GiB because a
    // page-zero covers the 4 GiB below, with the same low 32 bits.
    let src = format!("{}/c/smccc_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/smccc_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang smccc_dyn");
    assert!(status.success(), "smccc_dyn guest build failed");

    // steppy: nop×4; mrs cntvct_el0 (one step whether it traps+emulates or retires natively);
    // nop×3; then hello.s's exit(0) svc sequence. The M3 single-step micro-guest — Box_::step()
    // must advance exactly one instruction per call.
    let src = format!("{}/asm/steppy.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/steppy");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang steppy");
    assert!(status.success(), "steppy guest build failed");

    // spinloop: write(1,"spin!\n",6) after a ~606-insn spin, then exit(0) after a ~4003-insn spin.
    // Landmark 1's window is modest (clears a cost-gate cache threshold); landmark 2's window is
    // deliberately huge — the M4 checkpoint acceleration's synthetic target.
    let src = format!("{}/asm/spinloop.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/spinloop");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang spinloop");
    assert!(status.success(), "spinloop guest build failed");

    // longspin: two stores side by side and a `gettimeofday`, then 600,000 instructions with no system call (M67).
    let src = format!("{}/asm/longspin.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/longspin");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang longspin");
    assert!(status.success(), "longspin guest build failed");

    // Fixture file with known contents.
    let fixture = format!("{out}/fixture.txt");
    std::fs::write(&fixture, b"retrace-m1-fixture\n").unwrap();
    // Generate the path constant appended to the guest asm.
    let gen = format!("{out}/fileio_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global path\npath: .asciz \"{fixture}\"\n")).unwrap();
    let src = format!("{}/asm/fileio.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fileio");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang fileio");
    assert!(status.success(), "fileio guest build failed");

    // M26: a fixture LARGER than PTR_WINDOW_CAP (64 KiB), so one read() writes past the
    // record-side diff window. All 'A' except the final byte, which is 'Z' — the guest emits
    // only that last byte, so a truncated capture is a single wrong character on stdout.
    let big = format!("{out}/bigread_fixture.bin");
    let mut bytes = vec![b'A'; 0x18000];
    *bytes.last_mut().unwrap() = b'Z';
    std::fs::write(&big, &bytes).unwrap();
    let gen = format!("{out}/bigread_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global path\npath: .asciz \"{big}\"\n")).unwrap();
    let src = format!("{}/asm/bigread.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/bigread");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang bigread");
    assert!(status.success(), "bigread guest build failed");

    // M30: the mirror of bigread — a guest whose single write() hands the kernel 128 KiB of its
    // own memory to READ, with x4 deliberately pointing into that buffer so a band lands 64 KiB
    // downstream, inside what the kernel reads. The fixture for the canary's read-side hazard.
    // It writes to a FILE, not stdout: `is_console_write` makes fd 0/1/2 mirrored-and-faked in
    // retrace-core, so a stdout guest never reaches `forward_and_diff` and cannot exercise this.
    let outp = format!("{out}/bigwrite_out.bin");
    let gen = format!("{out}/bigwrite_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global outpath\noutpath: .asciz \"{outp}\"\n")).unwrap();
    let src = format!("{}/asm/bigwrite.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/bigwrite");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang bigwrite");
    assert!(status.success(), "bigwrite guest build failed");

    // M28: a guest whose sysctl FAILS with an undersized buffer, to measure whether the kernel
    // writes anyway — the failing-syscall path (capture and band skipped there until M35).
    let src = format!("{}/asm/failsysctl.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/failsysctl");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang failsysctl");
    assert!(status.success(), "failsysctl guest build failed");

    // M35: a guest whose sysctl(kern.proc.all) fails ENOMEM AFTER the kernel copied one full
    // kinfo_proc into its 648-byte buffer — the data half of the `if !err` hole.
    let src = format!("{}/asm/failproc.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/failproc");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang failproc");
    assert!(status.success(), "failproc guest build failed");

    // M37: a guest whose lseek offset is 0x4000 = TRAMPOLINE_IPA — a NUMBER that equals a mapped
    // guest IPA. The unit control for the §4b probe skip: a Scalar position is forwarded verbatim.
    let src = format!("{}/asm/scalarprobe.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/scalarprobe");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang scalarprobe");
    assert!(status.success(), "scalarprobe guest build failed");

    // M48: the static SPRR / cache-maintenance probe, with no commpage (§11a item 8). Task 0 Step 3
    // measured this exact text on the base binary.
    let src = format!("{}/asm/sprrprobe.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sprrprobe");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang sprrprobe");
    assert!(status.success(), "sprrprobe guest build failed");

    // M29: a guest issuing a legal NULL-oldp sysctl (size query) followed by one whose *oldlenp
    // (1 TiB) is far larger than any backing — the fixture for the DerefU64 refusal.
    let src = format!("{}/asm/oldlensysctl.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/oldlensysctl");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang oldlensysctl");
    assert!(status.success(), "oldlensysctl guest build failed");

    // mmap guest: allocates via SYS_mmap, writes the mapping with plain stores, munmaps.
    let src = format!("{}/asm/mmapguest.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/mmapguest");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang mmapguest");
    assert!(status.success(), "mmapguest build failed");

    // unaligned guest: an unaligned qword store faults MMU-off (Device memory), works
    // MMU-on with Normal memory; proves the stage-1 identity map is live with Normal attrs.
    let src = format!("{}/asm/unaligned.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/unaligned");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang unaligned");
    assert!(status.success(), "unaligned guest build failed");

    // pacguest: signs and authenticates a code pointer with pacia/autia; proves PAC engaged
    // (SCTLR_EL1.EnIA=1 + fixed APIA keys) and the sign/auth round-trip recovers the original.
    let src = format!("{}/asm/pacguest.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/pacguest");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang pacguest");
    assert!(status.success(), "pacguest build failed");

    // failsys: opens a path that does not exist; the failing open sets the carry flag and
    // returns errno (ENOENT=2) in x0, which the guest then exits with. Exercises the raw-svc
    // forwarder's error-ABI carry recording.
    let src = format!("{}/asm/failsys.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/failsys");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang failsys");
    assert!(status.success(), "failsys guest build failed");

    // unenum: issues syscall 8 — the kernel's `nosys` slot — then exits 0. M33's fail-loud e2e
    // fixture: the recorder must refuse to forward a syscall with no arg_kinds row, BY NAME.
    let src = format!("{}/asm/unenum.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/unenum");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang unenum");
    assert!(status.success(), "unenum guest build failed");

    // remap: mmap A, store, munmap A, mmap B, store, load-back, exit x0=0 on match. Proves
    // honored munmap (debt #2) lets the guest go on to reuse address space afterward.
    let src = format!("{}/asm/remap.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/remap");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang remap");
    assert!(status.success(), "remap guest build failed");

    // mmapfile: opens a fixture, mmap()s it PROT_READ file-backed (no MAP_ANON), reads the first
    // byte, writes it to stdout. Proves Task 8's anon-staged file-backed mmap: record pread()s
    // the file into anon guest pages and stages the bytes as recorded writes; replay reproduces
    // them with zero file access (the fixture may be deleted).
    let fixture = format!("{out}/mmapfile_fixture.txt");
    std::fs::write(&fixture, b"MMAPFILE-OK\n").unwrap();
    let gen = format!("{out}/mmapfile_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global path\npath: .asciz \"{fixture}\"\n")).unwrap();
    let src = format!("{}/asm/mmapfile.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/mmapfile");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang mmapfile");
    assert!(status.success(), "mmapfile guest build failed");

    // execmap: mmap()s a tiny FILE of code PROT_READ|PROT_EXEC (prot=5, MAP_PRIVATE) and blr's
    // into it, exiting with its return value (42). Proves runtime exec-mmap promotion: the VMM
    // installs RO+exec (ATTR_CODE) stage-1 pages for a PROT_EXEC mmap by editing the live page
    // tables, so the guest can execute mmap'd code under W^X. The fixture is the raw machine code
    // of `movz x0, #42 ; ret` (0xD2800540, 0xD65F03C0), little-endian.
    let fixture = format!("{out}/execmap_fixture.bin");
    std::fs::write(&fixture, [0x40u8, 0x05, 0x80, 0xD2, 0xC0, 0x03, 0x5F, 0xD6]).unwrap();
    let gen = format!("{out}/execmap_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global path\npath: .asciz \"{fixture}\"\n")).unwrap();
    let src = format!("{}/asm/execmap.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/execmap");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang execmap");
    assert!(status.success(), "execmap guest build failed");

    // tlbiexec: the M9 capability fixture. mmaps an anon RW region, TOUCHES it (so the block is
    // translated), then MAP_FIXED-exec-maps a file of code over it and blr's in. Proves the guest-side
    // TLBI oracle: without it, place_fixed refused the exec-over-live-backing map and the recorder
    // aborted. Same code fixture as execmap: `movz x0, #42 ; ret`.
    let fixture = format!("{out}/tlbiexec_fixture.bin");
    std::fs::write(&fixture, [0x40u8, 0x05, 0x80, 0xD2, 0xC0, 0x03, 0x5F, 0xD6]).unwrap();
    let gen = format!("{out}/tlbiexec_gen.s");
    std::fs::write(&gen, format!(".section __DATA,__data\n.p2align 3\n.global path\npath: .asciz \"{fixture}\"\n")).unwrap();
    let src = format!("{}/asm/tlbiexec.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tlbiexec");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src,&gen])
        .status().expect("clang tlbiexec");
    assert!(status.success(), "tlbiexec guest build failed");

    // machmsg: hand-builds a wire-format _kernelrpc_mach_vm_map (4811) MIG request and issues
    // mach_msg2 (svc -47); the box must service it on guest IPAs. Proves the M2-mach codec +
    // dispatch without dyld/libSystem in the loop.
    let src = format!("{}/asm/machmsg.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/machmsg");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang machmsg");
    assert!(status.success(), "machmsg guest build failed");

    // hello_dyn: a real dynamically-linked arm64 executable (normal toolchain, links libSystem).
    // Plain -arch arm64 (NOT arm64e — third-party arm64e builds are gated; the arm64e dyld loads a
    // plain-arm64 exe fine). Task 7 maps this + /usr/lib/dyld and builds dyld's process-start stack.
    let src = format!("{}/c/hello_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/hello_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang hello_dyn");
    assert!(status.success(), "hello_dyn guest build failed");

    // crashy: the M6 planted-bug dynamic guest — same recipe as hello_dyn (real toolchain, links
    // libSystem, plain -arch arm64). No -O, so the volatile off-by-one OOB store survives. Records
    // through real /usr/lib/dyld, then faults at 0x4000_DEAD_0000 => Stop::Fault (a recordable crash).
    let src = format!("{}/c/crashy.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/crashy");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang crashy");
    assert!(status.success(), "crashy guest build failed");

    // apple_dyn: M56 fixture printing argv[0] and the `executable_path=` apple string, so a relative
    // path is checked reaching the guest as typed. Same recipe as crashy.
    let src = format!("{}/c/apple_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/apple_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang apple_dyn");
    assert!(status.success(), "apple_dyn guest build failed");

    // crashthread: the M18 fast-follow fixture — threaded AND fatal, the intersection no guest in
    // the tree covered. Same recipe as crashy (real toolchain, links libSystem, plain -arch arm64,
    // no -O so the volatile faulting store survives); pthreads live in libSystem, so no -lpthread.
    let src = format!("{}/c/crashthread.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/crashthread");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang crashthread");
    assert!(status.success(), "crashthread guest build failed");

    // sigcatch_dyn: the M12 guest that catches SIGSEGV through APPLE's _sigtramp (libc's
    // sigaction() installs its own sa_tramp). Same recipe as crashy — real toolchain, links
    // libSystem, no -O so the volatile faulting store survives — and it faults at the same
    // 0x4000_DEAD_0000, a stage-1 fault that reaches Stop::Fault.
    let src = format!("{}/c/sigcatch_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sigcatch_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sigcatch_dyn");
    assert!(status.success(), "sigcatch_dyn guest build failed");

    // argv_echo: prints argv[1]. The M9 argv fixture — a real dynamic guest, same recipe as
    // hello_dyn (real toolchain, links libSystem, plain -arch arm64).
    let src = format!("{}/c/argv_echo.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/argv_echo");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang argv_echo");
    assert!(status.success(), "argv_echo guest build failed");

    // stdio_dyn: printf, whose flush reaches the kernel as write_nocancel (397). The M9 console
    // fixture — same recipe as hello_dyn (real toolchain, links libSystem, plain -arch arm64).
    let src = format!("{}/c/stdio_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/stdio_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang stdio_dyn");
    assert!(status.success(), "stdio_dyn guest build failed");

    // sharedmap_dyn: shared file mappings (stores reach the file, the file's changes reach the mapping).
    let src = format!("{}/c/sharedmap_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sharedmap_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sharedmap_dyn");
    assert!(status.success(), "sharedmap_dyn guest build failed");

    // closefd_dyn: prints, then closes its own stdout — jq's exit shape. Same recipe as hello_dyn.
    let src = format!("{}/c/closefd_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/closefd_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang closefd_dyn");
    assert!(status.success(), "closefd_dyn guest build failed");

    // fdtable_dyn: the M10 fd-table semantics fixture — asserts the guest sees fd 3 rather than
    // retrace's 17, and EBADF after close. Same recipe as hello_dyn.
    let src = format!("{}/c/fdtable_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fdtable_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang fdtable_dyn");
    assert!(status.success(), "fdtable_dyn guest build failed");

    // dup2_dyn: the M37 dup2 fixture — an alias of stdout stays a console write, a console slot
    // displaced by a file becomes a file write. Same recipe as hello_dyn.
    let src = format!("{}/c/dup2_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/dup2_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang dup2_dyn");
    assert!(status.success(), "dup2_dyn guest build failed");

    // pipe_dyn: the M38 pipe fixture — both ends reach the guest as adjacent guest numbers and
    // bytes round-trip. Same recipe as hello_dyn.
    let src = format!("{}/c/pipe_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/pipe_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang pipe_dyn");
    assert!(status.success(), "pipe_dyn guest build failed");

    // fdwidth_dyn: raw descriptor-operand calls with garbage in the register's upper half. Same recipe as hello_dyn.
    let src = format!("{}/c/fdwidth_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fdwidth_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang fdwidth_dyn");
    assert!(status.success(), "fdwidth_dyn guest build failed");

    // dupfd_dyn: the M38 F_DUPFD fixture — the new descriptor honours the guest minimum, writes
    // through it reach the file, F_DUPFD_CLOEXEC on stdout is a console alias. Same recipe as
    // hello_dyn.
    let src = format!("{}/c/dupfd_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/dupfd_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang dupfd_dyn");
    assert!(status.success(), "dupfd_dyn guest build failed");

    // bigsnap_dyn: the M64 fixture whose final snapshot passes 4 GiB (the trace's u64 record length).
    let src = format!("{}/c/bigsnap_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/bigsnap_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang bigsnap_dyn");
    assert!(status.success(), "bigsnap_dyn guest build failed");

    // vmremap_dyn: the M39 wall-1 guard — two shared mach_vm_remaps (own text page, called
    // through the alias; libffi-trampolines.dylib's __TEXT, compared through it). Also the native
    // protections probe. Same recipe as hello_dyn.
    let src = format!("{}/c/vmremap_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vmremap_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang vmremap_dyn");
    assert!(status.success(), "vmremap_dyn guest build failed");

    // longjmp_dyn: setjmp/longjmp and sigsetjmp/siglongjmp, which end in sigreturn(NULL, UC_*_ALT_STACK, 0).
    let src = format!("{}/c/longjmp_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/longjmp_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang longjmp_dyn");
    assert!(status.success(), "longjmp_dyn guest build failed");

    // atfdcwd_dyn: the M38 AT_FDCWD fixture — `fstatat(AT_FDCWD, ".")` prints `ok` when the
    // sentinel passes through translation. Same recipe as hello_dyn.
    let src = format!("{}/c/atfdcwd_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/atfdcwd_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang atfdcwd_dyn");
    assert!(status.success(), "atfdcwd_dyn guest build failed");

    // M54 t3: the exec fixtures. execself_dyn, exec_target_dyn and fc_execve are arm64 dynamic programs;
    // exec_x86 is built for x86_64 only (natively it runs under Rosetta; retrace refuses an exec of it).
    for (name, arch) in [("execself_dyn", "arm64"), ("exec_target_dyn", "arm64"), ("fc_execve", "arm64"), ("fc_spawn_exec", "arm64"), ("exec_x86", "x86_64")] {
        let src = format!("{}/c/{name}.c", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-arch", arch, "-Wno-deprecated-declarations", "-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("clang {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // kqinit_dyn: the M45 fixture — libdispatch's workqueue-kqueue init call, issued by hand
    // through `svc`, after a dispatch_async brings the workqueue up. Same recipe as hello_dyn.
    let src = format!("{}/c/kqinit_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/kqinit_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang kqinit_dyn");
    assert!(status.success(), "kqinit_dyn guest build failed");

    // after_dyn: the M46 fixture — dispatch_after on the synthetic clock (modes two, wall), and
    // mach_get_times against mach_absolute_time (mode clock, R7). Same recipe as hello_dyn.
    let src = format!("{}/c/after_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/after_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang after_dyn");
    assert!(status.success(), "after_dyn guest build failed");

    // timer_dyn: the M46 repeating timer-source fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/timer_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/timer_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang timer_dyn");
    assert!(status.success(), "timer_dyn guest build failed");

    // fsops_dyn: the M47 path-row fixture — mkdir, chdir, link, rename and utimes under a
    // directory the test names. Same recipe as hello_dyn.
    let src = format!("{}/c/fsops_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fsops_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang fsops_dyn");
    assert!(status.success(), "fsops_dyn guest build failed");

    // madv_dyn: the M47 madvise fixture — modes zero, reuse and bad. Same recipe as hello_dyn.
    let src = format!("{}/c/madv_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/madv_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang madv_dyn");
    assert!(status.success(), "madv_dyn guest build failed");

    // jitwp_dyn: the M48 JIT write-protect fixture — modes basic, v8, twothreads and fault. Same
    // recipe as madv_dyn.
    let src = format!("{}/c/jitwp_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/jitwp_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang jitwp_dyn");
    assert!(status.success(), "jitwp_dyn guest build failed");

    // simd_dyn: the M48 SIMD fixture — callee-saved d8-d15 across a thread switch and a sigreturn.
    // Same recipe as hello_dyn.
    let src = format!("{}/c/simd_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/simd_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang simd_dyn");
    assert!(status.success(), "simd_dyn guest build failed");

    // trim_dyn: the M48 partial-munmap fixture — V8's aligned-reservation trim; modes trim, head
    // and tail. Same recipe as hello_dyn.
    let src = format!("{}/c/trim_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/trim_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang trim_dyn");
    assert!(status.success(), "trim_dyn guest build failed");

    // faultcase_dyn: the M49 fault fixture — one NULL, low, unmapped, wild or overflowing access
    // per argv-selected case, with an optional SA_SIGINFO handler (`h`, or `a` on an alternate
    // stack); see the source's header. Same recipe as hello_dyn; pthreads are in libSystem.
    let src = format!("{}/c/faultcase_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/faultcase_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang faultcase_dyn");
    assert!(status.success(), "faultcase_dyn guest build failed");

    // kq_dyn: the M48 guest-kqueue fixture — modes probe, wake, timeout, tryselect, pipe, oneshot
    // and bad (spec §3h). Same recipe as hello_dyn; pthreads are in libSystem.
    let src = format!("{}/c/kq_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/kq_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang kq_dyn");
    assert!(status.success(), "kq_dyn guest build failed");

    // kqdup_dyn: the M53 t3 fixture — a duplicated guest kqueue, modes shared, outlives, fdclose and
    // mio. Same recipe as kq_dyn.
    let src = format!("{}/c/kqdup_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/kqdup_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang kqdup_dyn");
    assert!(status.success(), "kqdup_dyn guest build failed");

    // pollsel_dyn: the M53 t4 fixture — poll, select and pselect over guest pipes. Same recipe as
    // kqdup_dyn.
    let src = format!("{}/c/pollsel_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/pollsel_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang pollsel_dyn");
    assert!(status.success(), "pollsel_dyn guest build failed");

    // alarm_dyn: the M53 t5 fixture — ITIMER_REAL, alarm, pause, sigsuspend and an interrupted sleep.
    // Same recipe as pollsel_dyn.
    let src = format!("{}/c/alarm_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/alarm_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang alarm_dyn");
    assert!(status.success(), "alarm_dyn guest build failed");

    // sigblocked_dyn: the M55 t3 fixture — a handled or terminating signal to a thread blocked in a
    // semaphore wait, kevent, a condition variable or a join. Same recipe as alarm_dyn.
    let src = format!("{}/c/sigblocked_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sigblocked_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sigblocked_dyn");
    assert!(status.success(), "sigblocked_dyn guest build failed");

    // sockpair_dyn: the M55 t1 fixture — a Unix stream socket pair by mode. Same recipe as alarm_dyn.
    let src = format!("{}/c/sockpair_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sockpair_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sockpair_dyn");
    assert!(status.success(), "sockpair_dyn guest build failed");

    // tcp_dyn: the M65 fixture, loopback TCP by mode. Same recipe as sockpair_dyn.
    let src = format!("{}/c/tcp_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tcp_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-g","-o",&bin,&src])
        .status().expect("clang tcp_dyn");
    assert!(status.success(), "tcp_dyn guest build failed");

    // stream_dyn: the M65 D9 fixture, bytes across a stream inside the program or from outside it. `-g`, as tcp_dyn.
    let src = format!("{}/c/stream_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/stream_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-g","-o",&bin,&src])
        .status().expect("clang stream_dyn");
    assert!(status.success(), "stream_dyn guest build failed");

    // tcp_peer_dyn: the process outside the program for tcp_dyn's child modes (M65). `-g`: a debugger that follows a byte into its recording names
    // the line that sent it.
    let src = format!("{}/c/tcp_peer_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tcp_peer_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-g","-o",&bin,&src])
        .status().expect("clang tcp_peer_dyn");
    assert!(status.success(), "tcp_peer_dyn guest build failed");

    // outside_dyn: the M66 fixture, a program that waits on another program (tcp_peer_dyn) by mode. `-g`, as tcp_dyn.
    let src = format!("{}/c/outside_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/outside_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-g","-o",&bin,&src])
        .status().expect("clang outside_dyn");
    assert!(status.success(), "outside_dyn guest build failed");

    // blockio_dyn: the M55 t4 fixture, a blocking read or write on a guest pipe or socket that would wait
    // for another thread. Same recipe as alarm_dyn.
    let src = format!("{}/c/blockio_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/blockio_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang blockio_dyn");
    assert!(status.success(), "blockio_dyn guest build failed");

    // stall_dyn: the M52 §3i fixture — main spins on a flag a created thread would set. Same recipe
    // as hello_dyn; pthreads are in libSystem.
    let src = format!("{}/c/stall_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/stall_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang stall_dyn");
    assert!(status.success(), "stall_dyn guest build failed");

    // qtn_dyn: M64 — Quarantine's getinfo_fd and setinfo_fd through __mac_syscall. Same recipe as stall_dyn.
    let src = format!("{}/c/qtn_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/qtn_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang qtn_dyn");
    assert!(status.success(), "qtn_dyn guest build failed");

    // manythreads_dyn: the M64 fixture — 1 100 threads over a run, one signal, one os_unfair_lock.
    let src = format!("{}/c/manythreads_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/manythreads_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang manythreads_dyn");
    assert!(status.success(), "manythreads_dyn guest build failed");

    // clockio_dyn: the M62 fixture — a 200 ms time-bounded write+fsync loop. Same recipe as hello_dyn.
    let src = format!("{}/c/clockio_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/clockio_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang clockio_dyn");
    assert!(status.success(), "clockio_dyn guest build failed");

    // tvloop_dyn: the M52 fast-follow's fixture — 1000 gettimeofday calls with the timeval on the
    // stack. Same recipe as hello_dyn.
    let src = format!("{}/c/tvloop_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tvloop_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang tvloop_dyn");
    assert!(status.success(), "tvloop_dyn guest build failed");

    // rpath_dyn + librpath_dyn.dylib: the M47 AMFI fixture. The dylib's install name is @rpath/…
    // and the exe's LC_RPATH is @executable_path, so dyld expands @rpath only if AMFI's dyld policy
    // allows it. Both land in OUT_DIR side by side.
    let lib_src = format!("{}/c/librpath_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let lib = format!("{out}/librpath_dyn.dylib");
    println!("cargo:rerun-if-changed={lib_src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-dynamiclib","-install_name","@rpath/librpath_dyn.dylib","-o",&lib,&lib_src])
        .status().expect("clang librpath_dyn");
    assert!(status.success(), "librpath_dyn build failed");
    let src = format!("{}/c/rpath_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/rpath_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src,&lib,"-Wl,-rpath,@executable_path"])
        .status().expect("clang rpath_dyn");
    assert!(status.success(), "rpath_dyn guest build failed");

    // mrspair_dyn + mrspair_lib.dylib: the M49 store-exclusive fixture (spec §3e). Mode `dlopen`
    // loads the dylib by absolute path, so its install name is never resolved; both land in
    // OUT_DIR side by side. The rpath_dyn recipe, minus the link.
    let lib_src = format!("{}/c/mrspair_lib.c", env!("CARGO_MANIFEST_DIR"));
    let lib = format!("{out}/mrspair_lib.dylib");
    println!("cargo:rerun-if-changed={lib_src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-dynamiclib","-install_name","@rpath/mrspair_lib.dylib","-o",&lib,&lib_src])
        .status().expect("clang mrspair_lib");
    assert!(status.success(), "mrspair_lib build failed");
    let src = format!("{}/c/mrspair_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/mrspair_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang mrspair_dyn");
    assert!(status.success(), "mrspair_dyn guest build failed");

    // sbxpath_dyn: the M47 Sandbox call-4 fixture (t0, after H7) — libsystem_sandbox's
    // sandbox_container_path_for_pid, reached through libSystem's re-export, so no -lsandbox. Same
    // recipe as hello_dyn.
    let src = format!("{}/c/sbxpath_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sbxpath_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sbxpath_dyn");
    assert!(status.success(), "sbxpath_dyn guest build failed");

    // vmalign_dyn: the mach_vm_map alignment-mask guard — five 4 MiB maps with mask 0x3fffff
    // (trap, MIG 4811, both reservation routes, a hinted one), each printing whether the kernel's
    // answer was aligned. Same recipe as hello_dyn.
    let src = format!("{}/c/vmalign_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vmalign_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang vmalign_dyn");
    assert!(status.success(), "vmalign_dyn guest build failed");

    // vmfixed_dyn: M52 t1 (spec §3b) fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/vmfixed_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vmfixed_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang vmfixed_dyn");
    assert!(status.success(), "vmfixed_dyn guest build failed");

    // ipa40_dyn: M57 t3 (spec §3c) fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/ipa40_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/ipa40_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang ipa40_dyn");
    assert!(status.success(), "ipa40_dyn guest build failed");

    // tid_dyn: M52 t2 (spec §3c) fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/tid_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tid_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang tid_dyn");
    assert!(status.success(), "tid_dyn guest build failed");

    // hugerealloc_dyn: M52 t1 (spec §3b) fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/hugerealloc_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/hugerealloc_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang hugerealloc_dyn");
    assert!(status.success(), "hugerealloc_dyn guest build failed");

    // vmrealloc_dyn: M57 t7 fixture (mach_vm_reallocate by case). Same recipe as hello_dyn.
    let src = format!("{}/c/vmrealloc_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vmrealloc_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang vmrealloc_dyn");
    assert!(status.success(), "vmrealloc_dyn guest build failed");

    // vmcopy_dyn: M52 t1 (spec §3b) fixture. Same recipe as hello_dyn.
    let src = format!("{}/c/vmcopy_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vmcopy_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang vmcopy_dyn");
    assert!(status.success(), "vmcopy_dyn guest build failed");

    // reclaim_dyn and reclaimapi_dyn: M59 fixtures, the deferred-reclamation ring through malloc and
    // through libsystem_kernel's reclaim API. Same recipe as hello_dyn.
    for name in ["reclaim_dyn", "reclaimapi_dyn"] {
        let src = format!("{}/c/{name}.c", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-arch","arm64","-o",&bin,&src])
            .status().unwrap_or_else(|e| panic!("clang {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // vecgrow: M52 t1 (spec §3b) — a Vec grown past 2 MiB into an in-place huge chunk (to 24 MiB), then a thread spawn. Same recipe as hello_rust.
    let src = format!("{}/rs/vecgrow.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/vecgrow");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc vecgrow");
    assert!(status.success(), "vecgrow guest build failed");

    // forkfail_dyn: the M47 fork fixture — fork() with RLIMIT_NPROC lowered to 1; prints the errno.
    // Same recipe as hello_dyn.
    let src = format!("{}/c/forkfail_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/forkfail_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang forkfail_dyn");
    assert!(status.success(), "forkfail_dyn guest build failed");

    // condvar_dyn: the M48 condition-variable fixture — modes pingpong, broadcast, timedout,
    // timedsignal, onens and mutex (see its header). Same recipe as hello_dyn; pthreads live in
    // libSystem, so no -lpthread.
    let src = format!("{}/c/condvar_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/condvar_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang condvar_dyn");
    assert!(status.success(), "condvar_dyn guest build failed");

    // mutex_dyn: the M52 §3f contended-mutex fixture — modes two, four, relock, recursive,
    // errorcheck, cond and fairshare (see its header). Same recipe as condvar_dyn.
    let src = format!("{}/c/mutex_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/mutex_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang mutex_dyn");
    assert!(status.success(), "mutex_dyn guest build failed");

    // sleep_dyn: the M49 sleep fixture — sleep, usleep and nanosleep on the synthetic clock, two
    // sleepers, a polling loop, a sleep beside a runnable thread, a signalled sleeper and the refused
    // shapes, by mode (see its header). Same recipe as condvar_dyn; the raw `__semwait_signal` stubs
    // it declares are libsystem_kernel exports, so it links with no extra flag.
    let src = format!("{}/c/sleep_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sleep_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang sleep_dyn");
    assert!(status.success(), "sleep_dyn guest build failed");

    // semtimed_dyn: the M52 semaphore fixture — semaphore_timedwait and the kernel's count (a signal
    // with no waiter, a create's initial value, a destroy under a waiter), by mode (see its header).
    // Same recipe as sleep_dyn.
    let src = format!("{}/c/semtimed_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/semtimed_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang semtimed_dyn");
    assert!(status.success(), "semtimed_dyn guest build failed");

    // yield_dyn: the M52 yield fixture — sched_yield, pthread_yield_np, thread_switch and the zero-timeout
    // polls that would spin, by mode (see its header). Same recipe as sleep_dyn.
    let src = format!("{}/c/yield_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/yield_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang yield_dyn");
    assert!(status.success(), "yield_dyn guest build failed");

    // yieldspin: M52 §3e — a full-std Rust binary whose child yields ten times and then parks with a
    // timeout while main waits 60 s on a channel. Same rustc recipe as watchthread.
    let src = format!("{}/rs/yieldspin.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/yieldspin");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc yieldspin");
    assert!(status.success(), "yieldspin guest build failed");

    // fscopy: M64 — std::fs::copy onto an existing file. Same rustc recipe as yieldspin.
    let src = format!("{}/rs/fscopy.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fscopy");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc fscopy");
    assert!(status.success(), "fscopy guest build failed");

    // tcpchase: M65 D9 — a client that asserts on bytes a server thread sent over TCP. `-g` for file and line.
    let src = format!("{}/rs/tcpchase.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/tcpchase");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-g", "-o", &bin, &src])
        .status().expect("rustc tcpchase");
    assert!(status.success(), "tcpchase guest build failed");

    // outchase: M66 — a client that asserts on a byte another program (`tcp_peer_dyn`) sent it over TCP. `-g` for file and line.
    let src = format!("{}/rs/outchase.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/outchase");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-g", "-o", &bin, &src])
        .status().expect("rustc outchase");
    assert!(status.success(), "outchase guest build failed");

    // crosschase: M67 — a client and a server that are two programs (the same binary), for `explain` to follow a wrong value from the client's
    // assert into the server's recording. Built twice, `-g` and `-g -O`, because optimised code is what a release build runs and its lines differ.
    // `crosschase_s` has no line information, and `crosschase_r` is another program of the same name, as after a rebuild.
    for (name, flags) in [("crosschase", &["-g"][..]), ("crosschase_o", &["-g", "-O"][..]), ("crosschase_s", &[][..]),
                          ("crosschase_r", &["-g", "--cfg", "changed"][..])] {
        let src = format!("{}/rs/crosschase.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // sharedline: M67 — two statements that an optimised build writes with one store, `-g` and `-g -O`.
    for (name, flags) in [("sharedline", &["-g"][..]), ("sharedline_o", &["-g", "-O"][..])] {
        let src = format!("{}/rs/sharedline.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // inlined: M70 — functions that an optimised build puts into their callers, `-g` and `-g -C opt-level=3`.
    for (name, flags) in [("inlined", &["-g"][..]), ("inlined_o", &["-g", "-C", "opt-level=3"][..])] {
        let src = format!("{}/rs/inlined.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // compound: M69 — values with parts, of which an assert finds one to be wrong.
    for (name, flags) in [("compound", &["-g"][..]), ("compound_o", &["-g", "-C", "opt-level=3"][..])] {
        let src = format!("{}/rs/compound.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // operand: M67 — where an optimised build leaves the address of a failed assert's operand. Opt level 3, which drops the arguments it knows.
    for (name, flags) in [("operand", &["-g"][..]), ("operand_o", &["-g", "-C", "opt-level=3"][..])] {
        let src = format!("{}/rs/operand.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // lto: M67 — asserts under fat LTO, which drops the kind from `assert_failed_inner` where all of a program's asserts are of one kind.
    for (name, flags) in [("lto", &[][..]), ("lto_ne", &["--cfg", "ne"][..])] {
        let src = format!("{}/rs/lto.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin", "-g", "-C", "opt-level=3", "-C", "lto=fat", "-C", "codegen-units=1"])
            .args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // unfollowed: M67 — numbers and texts whose past holds an instruction `explain` does not follow. `-g` for file and line. `unfollowed_o` is optimised, and
    // exchanges by a pair of `ldxr` and `stxr` where the other has `cas`.
    for (name, flags) in [("unfollowed", &["-g"][..]), ("unfollowed_o", &["-g", "-O", "-C", "target-feature=-lse"][..])] {
        let src = format!("{}/rs/unfollowed.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // beside: M67 — numbers that lie with others in one register or one word, which can be 0. `-g` for file and line, and both builds without it too.
    for (name, flags) in [("beside", &["-g"][..]), ("beside_o", &["-g", "-C", "opt-level=3"][..]), ("beside_n", &[][..]), ("beside_no", &["-C", "opt-level=3"][..])] {
        let src = format!("{}/rs/beside.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // fields: M67 — values that share a register or a word with others. The C parts are objects beside the program, where their debug info stays: one is not
    // optimised, and one is, tuned for gdb, so that its compile unit does not say it.
    let mut objects = Vec::new();
    for (name, flags) in [("fields_kind", ["-g", "-O0"]), ("fields_pick", ["-ggdb", "-O2"])] {
        let (src, object) = (format!("{}/c/{name}.c", env!("CARGO_MANIFEST_DIR")), format!("{out}/{name}.o"));
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-target", "arm64-apple-macos", "-c"]).args(flags).args(["-o", &object, &src])
            .status().unwrap_or_else(|e| panic!("clang {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
        objects.push(format!("link-arg={object}"));
    }
    for (name, flags) in [("fields", &["-g"][..]), ("fields_o", &["-g", "-O"][..])] {
        let src = format!("{}/rs/fields.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-C", &objects[0], "-C", &objects[1], "-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    for (name, flags) in [("kept4", &["-g"][..]), ("kept4_o", &["-g", "-O"][..])] {
        let src = format!("{}/rs/kept4.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc).args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // cuts: M67 — numbers that a cast, a mask or a struct cut, and numbers that were changed above the bytes that hold them. The parts in C are not optimised in one object, and
    // are in the other.
    let src = format!("{}/c/cuts_c.c", env!("CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed={src}");
    let objects = [("cuts_c0", &["-g", "-O0"][..]), ("cuts_c2", &["-g", "-O2", "-DFAST"][..])].map(|(name, flags)| {
        let object = format!("{out}/{name}.o");
        let status = Command::new("clang")
            .args(["-target", "arm64-apple-macos", "-c"]).args(flags).args(["-o", &object, &src])
            .status().unwrap_or_else(|e| panic!("clang {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
        format!("link-arg={object}")
    });
    for (name, flags) in [("cuts", &["-g"][..]), ("cuts_o", &["-g", "-O"][..])] {
        let src = format!("{}/rs/cuts.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-C", &objects[0], "-C", &objects[1], "-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }
    for (name, flags) in [("cutline", &["-g"][..]), ("cutline_o", &["-g", "-O"][..])] {
        let src = format!("{}/rs/cutline.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc).args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // parsed: M67 — numbers that a program reads from text and computes with, and the tables that such a number chooses from. c/parsed_c.c is optimised in both, and c/sums_c.c as the
    // program is.
    let in_c = |name: &str, level: &str| {
        let (src, object) = (format!("{}/c/{name}.c", env!("CARGO_MANIFEST_DIR")), format!("{out}/{name}{level}.o"));
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-target", "arm64-apple-macos", "-c", "-g", level, "-o", &object, &src])
            .status().unwrap_or_else(|e| panic!("clang {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
        object
    };
    let object = in_c("parsed_c", "-O2");
    for (name, flags, level) in [("parsed", &["-g"][..], "-O0"), ("parsed_o", &["-g", "-O"][..], "-O2")] {
        let sums = in_c("sums_c", level);
        let src = format!("{}/rs/parsed.rs", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = Command::new(rustc)
            .args(["--target", "aarch64-apple-darwin"]).args(flags).args(["-C", &format!("link-arg={object}"), "-C", &format!("link-arg={sums}"), "-o", &bin, &src])
            .status().unwrap_or_else(|e| panic!("rustc {name}: {e}"));
        assert!(status.success(), "{name} guest build failed");
    }

    // clockreads: M52 §3h — a full-std Rust binary that reads Instant::now() 4 000 000 times and
    // prints whether its own first and last readings are under one second apart. Same rustc recipe
    // as yieldspin.
    let src = format!("{}/rs/clockreads.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/clockreads");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-O", "-o", &bin, &src])
        .status().expect("rustc clockreads");
    assert!(status.success(), "clockreads guest build failed");

    // closewrite_dyn: the M37 console-close fixture — closes fd 1 and fd 2, then writes to each;
    // exits 0 only if both writes are EBADF. Same recipe as hello_dyn.
    let src = format!("{}/c/closewrite_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/closewrite_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang closewrite_dyn");
    assert!(status.success(), "closewrite_dyn guest build failed");

    // dupkind_dyn: the M37 fix-wave fixture — a dup alias of stdout is a console write, and the
    // shell's save/restore-stdout idiom hands slot 1 its console kind back. Same recipe as hello_dyn.
    let src = format!("{}/c/dupkind_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/dupkind_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang dupkind_dyn");
    assert!(status.success(), "dupkind_dyn guest build failed");

    // strip47: signs a pointer with pacda then strips it with objc's 47-bit ISA_MASK; the result
    // equals the original ONLY if the PAC signature lands above bit 46 — i.e. only under a 47-bit
    // guest VA. The M2-va47 property test. -arch arm64e (Task 7, M7): with PAC posture now DERIVED
    // from the main executable's arch (Task 6), a plain-arm64 guest boots PAC-off and this
    // assertion goes vacuously true (pacda a no-op). This is the repo's first arm64e guest — it
    // never executes on the real host, only inside the VM, so the host's arm64e-runtime gating
    // does not apply; only the build needed to work (confirmed: `otool -hv` reports `ARM64 E`).
    // Making it genuinely arm64e is what exercises the PAC-ON branch of `pac_posture` end to end,
    // which would otherwise be dead code in every test the gate runs.
    let src = format!("{}/asm/strip47.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/strip47");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64e","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang strip47");
    assert!(status.success(), "strip47 guest build failed");

    // btchain: M44 B5 — `_start -> f1 -> f2 -> f3`, each frame's saved LR signed with paciasp, f3
    // crashing at the M6 GARBAGE_VA, so lldb's `bt` over gdb-remote must strip a PAC signature to
    // unwind past frame #0. -arch arm64e for the same reason as strip47 above: the PAC posture is
    // derived from the main executable's arch, and a plain-arm64 guest would boot PAC-off, leaving
    // every saved LR unsigned and the row vacuous. VM-only, like strip47.
    let src = format!("{}/asm/btchain.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/btchain");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64e","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang btchain");
    assert!(status.success(), "btchain guest build failed");

    // bfamstrip: pacdb-sign + corrupt + autdb -> FEAT_FPAC fault the box emulates by stripping.
    // The M2-bfam strip-on-FPAC property test. -arch arm64e (Task 7, M7): same reasoning as
    // strip47 above — with PAC posture derived from the main executable's arch, a plain-arm64
    // guest never FPAC-faults, so the strip-on-FPAC path never fires. This guest never executes
    // on the real host (VM-only), so arm64e-runtime gating doesn't apply; only the build needed
    // to work (confirmed: `otool -hv` reports `ARM64 E`).
    let src = format!("{}/asm/bfamstrip.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/bfamstrip");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64e","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang bfamstrip");
    assert!(status.success(), "bfamstrip guest build failed");

    // reservecommit: reserves a PROT_NONE region via _kernelrpc_mach_vm_map_trap (svc -15,
    // cur_protection=0), then first-touches two different pages inside it. Each touch faults (the
    // reservation is unbacked) and must be demand-committed by commit_reserved_page. The
    // M2-mmapcommit Task 1 micro-guest: proves reserve -> fault -> zero-fill commit -> store -> load.
    let src = format!("{}/asm/reservecommit.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/reservecommit");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang reservecommit");
    assert!(status.success(), "reservecommit guest build failed");

    // wildstore: stores to a wild unbacked, unreserved address (0xB_0000_0000). commit_reserved_page
    // must refuse it (the M2-mmapcommit negative guest); since M49, F2 converts it into a crash.
    let src = format!("{}/asm/wildstore.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/wildstore");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang wildstore");
    assert!(status.success(), "wildstore guest build failed");

    // carveout: reserves a PROT_NONE band (svc -15, cur_protection=0), punches an interior hole with
    // mach_vm_deallocate (svc -12), then commits ANYWHERE with hint = reservation base. The commit
    // must be forced into the carveout hole (base+0x10000), not honored at the raw hint — libmalloc's
    // guarded-metadata protocol in miniature. The M2-carveout Task 1 micro-guest.
    let src = format!("{}/asm/carveout.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/carveout");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang carveout");
    assert!(status.success(), "carveout guest build failed");

    // watchloop: 8 same-pc 8-byte stores to `target`, one strb to `target2` byte 0 (the BAS
    // negative), write(1, target, 8) — publishing target's address in the trace args — exit(0).
    // The M5 watchpoint guest: deterministic first-writer/last-writer ground truth.
    let src = format!("{}/asm/watchloop.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/watchloop");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang watchloop");
    assert!(status.success(), "watchloop guest build failed");

    // watchsweep (M40): one str pc sweeps buf[0..64] (so it runs on 40 other addresses before the
    // watched buf[40]), a second str rewrites buf[40], write(1, &buf[40], 8), exit(0). The guard
    // for watch-hit resolution by ADDRESS rather than by pc.
    let src = format!("{}/asm/watchsweep.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/watchsweep");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang watchsweep");
    assert!(status.success(), "watchsweep guest build failed");

    // copychain (M67): one value copied from memory to memory through registers of both kinds, an instruction at a time, then write(1, &the last copy, 8)
    // and exit(0). What `explain`'s chase of a copy checks at each step is tested on it.
    let src = format!("{}/asm/copychain.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/copychain");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang copychain");
    assert!(status.success(), "copychain guest build failed");

    // llsc (M42): exclusive (LL/SC) pairs under stepping and debug stops. t0's four shapes verbatim,
    // then clrex / a trapped timebase read / a syscall between the halves, a branch-out, and a
    // retry loop in the exit window. Each shape publishes its outcome in the next syscall's args.
    let src = format!("{}/asm/llsc.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/llsc");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang llsc");
    assert!(status.success(), "llsc guest build failed");

    // llscbound (M42 final-review F1): a load-exclusive whose sequence a taken cbnz leaves, then more
    // than 16 non-exiting instructions before a breakpoint target. The witness for run()'s 16-step
    // pair prologue and the shadow drop after it (spec §3e). Separate, so llsc's coordinates hold.
    let src = format!("{}/asm/llscbound.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/llscbound");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang llscbound");
    assert!(status.success(), "llscbound guest build failed");

    // llscedge (M43 §3i): two step-path shapes M42's final review left panicking — a
    // base-aliasing load-exclusive, and a pair on a read-only word whose recording ends in the fault.
    let src = format!("{}/asm/llscedge.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/llscedge");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang llscedge");
    assert!(status.success(), "llscedge guest build failed");

    // crash: stores to VA 0x4000_DEAD_0000 (bit 46 set), which no stage-1 table entry covers => a
    // stage-1 translation fault delivered via the EL1 trampoline => Stop::Fault (a recordable crash,
    // not a retrace bug). The M6 data-abort crash guest. Contrast wildstore.s (stage-2, which M49 F2 converts).
    let src = format!("{}/asm/crash.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/crash");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang crash");
    assert!(status.success(), "crash guest build failed");

    // crashjmp: branches to the same never-mapped VA => the instruction FETCH takes a stage-1
    // translation fault (EC 0x20, lower-EL instruction abort). The M6 instruction-abort crash guest.
    let src = format!("{}/asm/crashjmp.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/crashjmp");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang crashjmp");
    assert!(status.success(), "crashjmp guest build failed");

    // hello_rust: M7 rung 1 — a real Rust binary from the real toolchain, full std. rustc on a
    // single file takes no cargo lock, so there is no build recursion; RUSTC is the toolchain cargo
    // is already using (pinned 1.95.0), so the guest can't drift to a different compiler than the
    // workspace. Plain --target aarch64-apple-darwin (NOT arm64e, per the ladder's premise that
    // self-built binaries are arm64); links libSystem via /usr/lib/dyld like hello_dyn.
    let src = format!("{}/rs/hello_rust.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/hello_rust");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc hello_rust");
    assert!(status.success(), "hello_rust guest build failed");

    // usrstack: the M8-stack fixture. Issues sysctl(KERN_USRSTACK64), getrlimit(RLIMIT_STACK), and
    // an anonymous MAP_FIXED mmap, then publishes all four results as u64s on stdout. Plain
    // -arch arm64 freestanding, like the other micro-guests.
    let src = format!("{}/asm/usrstack.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/usrstack");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang usrstack");
    assert!(status.success(), "usrstack guest build failed");

    // fixedinner: the M8-stack straddle-cover fixture. mmaps two 4-page anon regions, fills them,
    // then punches a MAP_FIXED page into the middle of one and at the base of the other, and
    // publishes the returned addresses plus the surrounding bytes -- proving a partial FIXED
    // overwrite trims the backing instead of dropping it wholesale.
    let src = format!("{}/asm/fixedinner.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/fixedinner");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang fixedinner");
    assert!(status.success(), "fixedinner guest build failed");

    // wildfixed: the M8-stack fast-follow fixture. mmaps MAP_FIXED at an address outside the
    // guest's 36-bit IPA space (the one libstd's install_main_guard actually computes) and
    // publishes the carry + errno, proving the guest gets EINVAL back instead of the recorder
    // aborting inside hv_vm_map.
    let src = format!("{}/asm/wildfixed.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/wildfixed");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang wildfixed");
    assert!(status.success(), "wildfixed guest build failed");

    // panicky: M11's headline — a real full-std Rust binary whose panic reaches abort()/SIGABRT.
    // Same recipe as hello_rust (same RUSTC, same target) plus -C panic=abort, which is REQUIRED
    // and was measured: with the default panic=unwind this program exits 101 without ever raising a
    // signal, exercising nothing M11 added. With panic=abort it exits 134 (128 + SIGABRT).
    let src = format!("{}/rs/panicky.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/panicky");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-C", "panic=abort", "-o", &bin, &src])
        .status().expect("rustc panicky");
    assert!(status.success(), "panicky guest build failed");

    // segvy: M12's headline — a stock full-std Rust binary that faults on a wild pointer, so
    // libstd's OWN SIGSEGV handler runs, resets to SIG_DFL and returns, and the re-executed store
    // kills it. Same recipe as panicky MINUS -C panic=abort: a hardware fault is not a panic, so
    // no flag is needed to reach a signal here.
    let src = format!("{}/rs/segvy.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/segvy");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc segvy");
    assert!(status.success(), "segvy guest build failed");

    // protnone: touches an mmap'd RW page (populating the TLB), mprotects it PROT_NONE, then stores
    // again — which must take a stage-1 PERMISSION fault. The M13 t7 mechanism guest; the pre-touch
    // is what makes protect_none's TLBI load-bearing rather than decorative.
    let src = format!("{}/asm/protnone.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/protnone");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang protnone");
    assert!(status.success(), "protnone guest build failed");

    // protrestore: the same page protected PROT_NONE and then returned to RW, proving unprotect's
    // flush too — a stale restrictive entry would fault the post-restore store. Exits 0 on success.
    let src = format!("{}/asm/protrestore.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/protrestore");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang protrestore");
    assert!(status.success(), "protrestore guest build failed");

    // protnone_mach: the M13 t9 twin of protnone.s, protecting through mach_vm_protect (svc -14)
    // rather than mprotect (74). Before M13 that arm returned KERN_SUCCESS without calling the box.
    let src = format!("{}/asm/protnone_mach.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/protnone_mach");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang protnone_mach");
    assert!(status.success(), "protnone_mach guest build failed");

    // protreserve: the M13 t10 fail-loud negative — mprotect(PROT_NONE) over a page inside an
    // UNCOMMITTED reservation. protect_none must assert rather than let commit_reserved_page
    // silently materialize the page at the next touch.
    let src = format!("{}/asm/protreserve.s", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/protreserve");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
        .status().expect("clang protreserve");
    assert!(status.success(), "protreserve guest build failed");

    // protrust: M13's headline — a stock full-std Rust binary that mprotects one of its own pages
    // PROT_NONE and stores through it. Same rustc recipe as segvy (no -C panic=abort: a protection
    // fault is not a panic).
    let src = format!("{}/rs/protrust.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/protrust");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc protrust");
    assert!(status.success(), "protrust guest build failed");

    // threadrust: M14's headline — a stock full-std Rust binary that spawns a thread and joins it.
    // Same rustc recipe as protrust: no -C panic=abort, since nothing here is expected to panic.
    let src = format!("{}/rs/threadrust.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/threadrust");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc threadrust");
    assert!(status.success(), "threadrust guest build failed");

    // watchthread: M15's headline — a stock full-std Rust binary with two threads that write
    // DIFFERENT addresses. Same rustc recipe as threadrust.
    let src = format!("{}/rs/watchthread.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/watchthread");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc watchthread");
    assert!(status.success(), "watchthread guest build failed");

    // sigthread: M16's headline — a full-std Rust binary whose MAIN signals its CHILD by name.
    // Same rustc recipe as watchthread.
    let src = format!("{}/rs/sigthread.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sigthread");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc sigthread");
    assert!(status.success(), "sigthread guest build failed");

    // sigblocked: the guest for the sigblocked_e2e gate, which M17 un-parked — a signal whose target
    // is BLOCKED in __ulock_wait, not merely not-current. Same rustc recipe as sigthread.
    let src = format!("{}/rs/sigblocked.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/sigblocked");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc sigblocked");
    assert!(status.success(), "sigblocked guest build failed");

    // overflow: the guest for the PARKED stackoverflow_rust_e2e gate (M8 spec risk R3). Built so the
    // parked test is real code that compiles and can be un-ignored the day R3 is fixed.
    let src = format!("{}/rs/overflow.rs", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/overflow");
    println!("cargo:rerun-if-changed={src}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc overflow");
    assert!(status.success(), "overflow guest build failed");

    // M11 signal guests. raise: kill(getpid(), SIGABRT) — the terminal mechanism, and it exercises
    // the self-pid check as a side effect. sigign: the same raise with SIGABRT set to SIG_IGN first,
    // proving the guest keeps running (the branch the terminal gate cannot reach). killother:
    // kill(1, SIGKILL) — the safety boundary; the recorder must abort rather than signal launchd.
    // M12 delivery fixtures. Freestanding with their OWN trampolines, so they test retrace's entry
    // contract without libc's _sigtramp in the way. sigframe: validates every entry register, one
    // exit code per failed check. segvcatch: faults, and its handler advances __ss.__pc past the
    // store so sigreturn resuming MUTATED state is what lets it finish. altstack: SA_ONSTACK, and
    // the handler checks its own sp is inside the alt stack. vecsurvive: the handler clobbers v8,
    // so only a real vector restore exits 0. blockedfault: faults with SIGSEGV blocked — the
    // fail-loud fixture, which never exits cleanly by design.
    for name in ["raise", "sigign", "killother",
                 "sigframe", "segvcatch", "altstack", "vecsurvive", "blockedfault"] {
        let src = format!("{}/asm/{name}.s", env!("CARGO_MANIFEST_DIR"));
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-arch","arm64","-nostdlib","-static","-Wl,-e,_start","-o",&bin,&src])
            .status().expect("clang signal guest");
        assert!(status.success(), "{name} guest build failed");
    }

    // dispatch_dyn: M18's headline — a real dynamic guest that uses libdispatch. Same recipe as
    // hello_dyn (real toolchain, links libSystem, plain -arch arm64); blocks need no extra flags
    // because libSystem carries the blocks runtime.
    let src = format!("{}/c/dispatch_dyn.c", env!("CARGO_MANIFEST_DIR"));
    let bin = format!("{out}/dispatch_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang")
        .args(["-arch","arm64","-o",&bin,&src])
        .status().expect("clang dispatch_dyn");
    assert!(status.success(), "dispatch_dyn guest build failed");

    // M48 Task 8 (spec §3g, D1): the N-API addon of node's crash demo, built only where Homebrew's
    // node headers are. Elsewhere it is skipped with a warning and `NODE_CRASH_ADDON` is `None`,
    // so the crate builds clean and `node_crash_e2e` announces its skip. The header is registered
    // for re-runs only when it exists: cargo re-runs a build script on every build while a
    // rerun-if-changed path is missing, which would rebuild every fixture each time. So a machine
    // that installs node later rebuilds the addon at the next change to this crate.
    let napi = "/opt/homebrew/include/node/node_api.h";
    let src = format!("{}/node/crash_addon.c", env!("CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed={src}");
    if std::path::Path::new(napi).exists() {
        println!("cargo:rerun-if-changed={napi}");
        let bin = format!("{out}/crash_addon.node");
        let status = Command::new("clang")
            .args(["-arch", "arm64", "-bundle", "-undefined", "dynamic_lookup",
                   "-I", "/opt/homebrew/include/node", "-o", &bin, &src])
            .status().expect("clang crash_addon");
        assert!(status.success(), "the node crash addon failed to build against {napi}");
        println!("cargo:rustc-env=RETRACE_NODE_CRASH_ADDON={bin}");
    } else {
        println!("cargo:warning=SKIPPED the node crash addon: {napi} not found (`brew install node`); \
                  NODE_CRASH_ADDON is None and node_crash_e2e will announce its skip");
    }

    // M49 Task 1 (spec §3b): the first-contact corpus, tier 1 — what a newcomer tries first, one
    // fixture each, every one's outcome pinned by firstcontact_e2e. C takes the hello_dyn recipe and
    // C++ the same with -std=c++17 (plain -arch arm64, the real toolchain, libSystem through real
    // dyld; no -O, so every volatile fault and fc_stack_overflow's recursion survive).
    let dir = env!("CARGO_MANIFEST_DIR");
    for name in ["fc_null_load", "fc_null_store", "fc_null_call", "fc_munmapped", "fc_low_store",
                 "fc_stack_overflow", "fc_uaf", "fc_assert", "fc_sleep", "fc_usleep", "fc_nanosleep",
                 "fc_mutex", "fc_fileio", "fc_env", "fc_c_trap", "fc_signal", "fc_posix", "fc_spawn_child", "spawn_dyn", "fc_sockpair", "fc_sigpipe", "child_dyn"] {
        let src = format!("{dir}/c/{name}.c");
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-arch", "arm64", "-o", &bin, &src])
            .status().expect("clang first-contact fixture");
        assert!(status.success(), "{name} guest build failed");
    }
    for name in ["fc_cpp_hello", "fc_cpp_throw", "fc_cpp_terminate", "fc_cpp_thread", "fc_cpp_sleep",
                 "mutex_cpp"] {
        let src = format!("{dir}/cpp/{name}.cpp");
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang++")
            .args(["-std=c++17", "-arch", "arm64", "-o", &bin, &src])
            .status().expect("clang++ first-contact fixture");
        assert!(status.success(), "{name} guest build failed");
    }
    // Rust takes the hello_rust recipe (cargo's own RUSTC, plain aarch64-apple-darwin). The three
    // harnesses are `rustc --test` builds, which firstcontact_e2e runs with no arguments, as `cargo
    // test` runs the binary it builds.
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    for (name, harness) in [("fc_rs_null", false), ("fc_rs_sleep", false),
                            ("fc_rs_tests", true), ("fc_rs_tests_fail", true), ("fc_rs_threads", true),
                            ("fc_rs_fs", false), ("fc_rs_exec", false), ("fc_rs_sockpair", false)] {
        let src = format!("{dir}/rs/{name}.rs");
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let mut rc = Command::new(&rustc);
        if harness { rc.arg("--test"); }
        let status = rc.args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
            .status().expect("rustc first-contact fixture");
        assert!(status.success(), "{name} guest build failed");
    }
    // M50 (spec §3f): the clean-failure fixtures cleanfail_e2e drives. cf_walls takes the hello_dyn
    // recipe (plain -arch arm64, libSystem through real dyld) and cf_rs_chroot the hello_rust one.
    // Named cf_, not fc_: firstcontact_e2e's one-row-per-fixture check reads every fc_ source.
    let src = format!("{dir}/c/cf_walls.c");
    let bin = format!("{out}/cf_walls");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang").args(["-arch", "arm64", "-o", &bin, &src])
        .status().expect("clang cf_walls");
    assert!(status.success(), "cf_walls guest build failed");
    let src = format!("{dir}/rs/cf_rs_chroot.rs");
    let bin = format!("{out}/cf_rs_chroot");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new(&rustc).args(["--target", "aarch64-apple-darwin", "-o", &bin, &src])
        .status().expect("rustc cf_rs_chroot");
    assert!(status.success(), "cf_rs_chroot guest build failed");
    // M53 (spec §3b): posix_dyn, the hello_dyn recipe. fc_posix includes its source (build.rs's fc_ loop).
    let src = format!("{dir}/c/posix_dyn.c");
    let bin = format!("{out}/posix_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang").args(["-arch", "arm64", "-o", &bin, &src])
        .status().expect("clang posix_dyn");
    assert!(status.success(), "posix_dyn guest build failed");
    // M53 t2 (spec §3c): iovec_dyn, the hello_dyn recipe.
    let src = format!("{dir}/c/iovec_dyn.c");
    let bin = format!("{out}/iovec_dyn");
    println!("cargo:rerun-if-changed={src}");
    let status = Command::new("clang").args(["-arch", "arm64", "-o", &bin, &src])
        .status().expect("clang iovec_dyn");
    assert!(status.success(), "iovec_dyn guest build failed");
    // M51: the fidelity fixtures, the hello_dyn recipe. Named fid_, not fc_: firstcontact_e2e's
    // one-row-per-fixture check reads every fc_ source.
    for name in ["fid_output", "fid_traps", "fid_frames", "fid_env", "fid_signals", "fid_badptr"] {
        let src = format!("{dir}/c/{name}.c");
        let bin = format!("{out}/{name}");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang").args(["-arch", "arm64", "-o", &bin, &src])
            .status().expect("clang fidelity fixture");
        assert!(status.success(), "{name} guest build failed");
    }
    // M51 §3g: a program whose dylib is gone at launch, so dyld ends it through abort_with_payload.
    // The dylib is built only to link against, in a directory of its own, and then deleted.
    {
        let gone = format!("{out}/fid-gone");
        std::fs::create_dir_all(&gone).expect("create fid-gone");
        let lib_src = format!("{gone}/fidgone.c");
        std::fs::write(&lib_src, "int fid_gone_value(void) { return 7; }\n").expect("write fidgone.c");
        let lib = format!("{gone}/libfidgone.dylib");
        let src = format!("{dir}/c/fid_missing.c");
        println!("cargo:rerun-if-changed={src}");
        let status = Command::new("clang")
            .args(["-arch", "arm64", "-dynamiclib", "-install_name", "@rpath/libfidgone.dylib", "-o", &lib, &lib_src])
            .status().expect("clang fidgone dylib");
        assert!(status.success(), "libfidgone build failed");
        let status = Command::new("clang")
            .args(["-arch", "arm64", "-o", &format!("{out}/fid_missing"), &src, "-L", &gone, "-lfidgone",
                   &format!("-Wl,-rpath,{gone}")])
            .status().expect("clang fid_missing");
        assert!(status.success(), "fid_missing build failed");
        std::fs::remove_file(&lib).expect("delete libfidgone.dylib");
    }
    // Swift (R11): built only where `swiftc --version` runs; elsewhere each FC_SW_* constant names a
    // file that does not exist and firstcontact_e2e announces `SKIPPED (no swiftc)` for its row. The
    // target is pinned to arm64-apple-macosx26.0, what swiftc 6.3.3 chose on the probe host, so the
    // runtime paths a fixture takes do not move with the SDK. The sources are registered either way,
    // so an edit to one rebuilds on a machine that has swiftc.
    let swift = ["fc_sw_hello", "fc_sw_throw", "fc_sw_oob", "fc_sw_unwrap", "fc_sw_sleep", "fc_sw_gcd",
                 "fc_sw_async"];
    for name in swift { println!("cargo:rerun-if-changed={dir}/swift/{name}.swift"); }
    let swiftc = Command::new("swiftc").arg("--version").output().is_ok_and(|o| o.status.success());
    if swiftc {
        for name in swift {
            let src = format!("{dir}/swift/{name}.swift");
            let bin = format!("{out}/{name}");
            let status = Command::new("swiftc")
                .args(["-target", "arm64-apple-macosx26.0", "-o", &bin, &src])
                .status().expect("swiftc first-contact fixture");
            assert!(status.success(), "{name} guest build failed");
        }
    } else {
        println!("cargo:warning=SKIPPED the Swift first-contact fixtures: `swiftc --version` did not run; \
                  firstcontact_e2e will announce SKIPPED (no swiftc) for each Swift row");
    }
}
