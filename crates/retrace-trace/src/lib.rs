mod pages;
use serde::{Serialize, Deserialize};
use std::fs::File;
use std::io::{self, Read, Write, BufWriter};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Regs { pub x: [u64;31], pub pc: u64, pub sp_el0: u64, pub cpsr: u64 }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region { pub ipa: u64, pub bytes: Vec<u8> }

/// M65: what record learned from the host about a socket call, which replay (executing no syscall) cannot ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetNote {
    /// A listener's bound address, as the host's `getsockname` bytes (an ephemeral port is the host's choice).
    Bound { addr: Vec<u8> },
    /// A local connect's verdict.
    Connect(ConnectVerdict),
    /// Which kind of connection an accept took.
    Accepted(AcceptFrom),
    /// The call parked its thread (a blocking socket call that would wait for another thread of the program). The
    /// landmark carries the guest's own `num` and `args` and returns nothing: the call is re-issued at its wake and
    /// completes as its own landmark.
    Parked,
    /// M66: the call parked on a thing only another program can make ready: a blocking `accept` on a listener with no
    /// in-program connection pending, or a blocking read or write (any of the family: `recvfrom`, `readv`, `sendto`,
    /// `writev`, and a `sendmsg`) on a connection to a program outside this one, when the host had nothing for it. Whether
    /// such a call waits depends on the host, so replay reads this landmark instead of deciding.
    /// `sent` is the bytes of a write that went in a non-blocking piece before it parked, counted into the call's total, or the bytes
    /// of a `recv(MSG_WAITALL)` that were taken in a piece before it parked for the rest (the landmark's `writes` are those bytes, which
    /// replay puts in the program's buffer, and the call's own landmark answers the total); 0 for an accept, any other read, or a
    /// `sendmsg`, which parks whole. Like `Parked`, the landmark carries the guest's own `num` and `args`
    /// and returns nothing: the thread is woken by an `OutsideWake` that names its descriptor (or by its own `SO_RCVTIMEO` or
    /// `SO_SNDTIMEO` deadline, on the guest clock), and re-issues the call, which completes as its own landmark. If the host's readiness went away between the wake and the re-issue, that call parks
    /// again and leaves another `OutsideParked`.
    OutsideParked { sent: u64 },
    /// M66: the outside events one guest `kevent` call delivered, as the host's kqueue reported them.
    Kevents { events: Vec<HostKevent> },
    /// M66: the host's `revents` for the descriptors of a `poll` or `select` call that only it answers (a connection to another program,
    /// a pipe a child holds in a set that holds a socket, a listener's connections from outside), by guest descriptor, each once. The call's
    /// other descriptors are the model's, so are in no note. A call with none of these carries no note, and one that does carries it
    /// whether it returns at once, blocks (its wake then carries the host's answer) or fails with `EBADF` for a descriptor that is not
    /// open (a `select`'s, after the host was asked). A call that fails before the host is asked carries none.
    Polled { revents: Vec<(u64, i16)> },
}

/// M66: one event the host's kqueue reported for a connection to another program. `fd` is the guest descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKevent { pub fd: u64, pub filter: i16, pub flags: u16, pub fflags: u32, pub data: i64 }

/// M66: an outside connection's two addresses, as the host's `getsockname` and `getpeername` return them (the
/// `sockaddr` bytes). Replay cannot ask the host, so a recording carries them; replay never recomputes one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnAddrs { pub local: Vec<u8>, pub peer: Vec<u8> }

/// M66: where in a scheduling point an outside wake was taken. A scheduling point is the settle after a landmark that blocks or
/// ends the running thread (`schedule_after_block`), and a wake is taken at most once in it. Replay takes the recorded wake only
/// where it matches, so a wake that lands elsewhere is left over, which is a divergence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeAt {
    /// The look at the entry of the scheduling point, before anything is fired or picked: it does not wait (its `clock` is 0).
    Entry,
    /// The idle point: nothing is runnable, so record waits on the host. `pass` counts the idle jumps this scheduling point
    /// had already made, so the wait that ends at the next guest deadline (the wake replaces that pass's jump, and the clock
    /// moves by the time waited and not to the deadline) and the unbounded wait when no deadline is left are told apart from
    /// the waits before them.
    Idle { pass: u32 },
}

/// M66: what became ready at an outside wake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeReady {
    /// A guest descriptor a parked accept, read or write waits on, with the `revents` the wait is judged by on both sides: the
    /// wanted event (`POLLIN` for an accept or a read, `POLLOUT` for a write), or the end of the connection, an error or an invalid
    /// descriptor (`POLLHUP`, `POLLERR`, `POLLNVAL`), which the re-issued call answers at once. They are the host's `poll`, with two
    /// differences: a listener that holds a connection record already took off its queue reports `POLLIN` too (the host cannot see
    /// it), and a descriptor whose parked reads are all `MSG_WAITALL` reads for more bytes than it holds was polled without `POLLIN`
    /// (so only its end shows). Every thread parked on the descriptor whose wait `revents` ends is woken, in thread order.
    Fd { fd: u64, revents: i16 },
    /// The events the host reported for guest kqueue `kq`'s outside members, delivered to the thread blocked in `kevent` on it (a
    /// divergence on replay if no thread is, or the events do not fit its knotes and the room its call left).
    Kqueue { kq: u64, events: Vec<HostKevent> },
    /// The host's `revents` for the descriptors it answers in `thread`'s blocked `poll` or `select` (an outside end, a pipe a child holds,
    /// a listener), by guest descriptor: each once, with only bits its entry asked for and the three the kernel always reports. The
    /// thread's reply is made from them and the model's answer for the rest of its set. A divergence on replay if the thread is not
    /// blocked in a call that holds those descriptors, or what is reported leaves it nothing ready.
    Poll { thread: u32, revents: Vec<(u64, i16)> },
}

/// M66: another program answered. Recorded at a scheduling point, never inside a call, so replay applies it at the
/// same point: it is in the file right after the landmark whose settle took it, and is not a landmark itself.
/// `thread` is the thread current at that point (the one that blocked or exited), which replay checks after it has
/// compared everything else about the wake; `clock` is the host ticks the program lived through in a real wait, 0 for a
/// zero-timeout look, which both sides add to the synthetic clock. Replay reports as a divergence a wake that names a
/// descriptor no thread waits on, one that wakes nobody, one the settle does not take where it was taken, and one tagged
/// with another thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideWake { pub thread: u32, pub clock: u64, pub at: WakeAt, pub ready: Vec<WakeReady> }

/// M65: the host's verdict on a `connect` to a local address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectVerdict {
    /// The address is a listener inside the program (the TCP model's id for it, the same on both sides).
    InProgram { listener: u64 },
    /// Nothing listens there; the host refused the connection.
    Refused,
    /// The host accepted it: a peer outside the program. M66: with the connection's two addresses.
    Outside { conn: ConnAddrs },
}

/// M65: where an accepted connection came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcceptFrom {
    /// A client inside the program.
    InProgram,
    /// A peer outside the program, accepted by the host. M66: with the connection's two addresses.
    Outside { conn: ConnAddrs },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
// exact shape is a cross-crate contract; boxing a variant would change the trace format
#[allow(clippy::large_enum_variant)]
pub enum Event {
    Snapshot { regs: Regs, mem: Vec<Region> },
    // M38: the field order is the wire order; `ret1` (x1, the second return register — `pipe`'s
    // write end) sits beside `ret`. Zero on every row but a `returns_fd_pair` one.
    Syscall { num: u64, args: [u64;8], ret: u64, ret1: u64, err: bool, writes: Vec<Region>, thread: u32, clock: u64,
        /// M65: what record learned from the host about a socket that replay cannot ask. `None` on every other call.
        net: Option<NetNote> },
    /// M16: `thread` is the thread that called `exit`/`exit_group` — always the current thread;
    /// permanent, not a placeholder (`record_box`'s `SYS_EXIT` arm `break`s the record loop right
    /// after appending this event, so at most one `Event::Exit` can ever exist in a trace and its
    /// tag is unambiguous).
    Exit { code: u64, thread: u32 },
    /// M16: `thread` is the thread that faulted — always the current thread; permanent, not a
    /// placeholder (the vCPU that trapped IS the thread that faulted).
    ///
    /// M51 §3c: `sig` is the signal the process died of: the fault's own (`siginfo_of`), or, for a
    /// handler whose frame could not be pushed, the one the kernel kills with instead (§3d). The exit
    /// code is `128 + sig`.
    Crash { pc: u64, esr: u64, far: u64, sig: u64, thread: u32 },
    /// M11: the guest raised a signal on itself whose disposition is the default fatal action.
    /// Terminal, exactly like `Crash` — followed by the final memory.
    ///
    /// Deliberately NOT folded into `Crash` with a synthetic ESR: a signal is not a fault, and a
    /// SIGABRT printing as a fault bearing an ESR the hardware never produced is a lie the debug
    /// output would carry forever. `pc` names the raise site, which is what makes it useful.
    ///
    /// M16: `thread` is the **raising** thread, matching `pc`'s raise-site semantics — permanent,
    /// not a placeholder. `Signal` is terminal, so the thread it names never executes again;
    /// tagging the raiser (not a receiver, which does not exist here) keeps `pc` and `thread`
    /// describing the same event.
    Signal { sig: u64, pc: u64, thread: u32 },
    /// M12: control transferred to one of the guest's own signal handlers.
    ///
    /// NOT terminal — the guest keeps running inside the handler, and a later `sigreturn`(184)
    /// syscall event brings it back. One shape for BOTH causes (a fault, and a self-raise via
    /// kill/__pthread_kill) so there is one seek target, one debug line, and one replay mirror.
    ///
    /// Deliberately a trace event rather than emulation hidden inside `Box_::run()`: symmetry rule
    /// 2's precedents (the timebase MRS, the undef-MRS, the FPAC strip) are INSTRUCTION emulations —
    /// micro, high-frequency, semantically invisible. Entering a handler is a control transfer, and
    /// "rewind to where the signal was delivered" is a query a reverse debugger's users have.
    ///
    /// `writes` carries the frame bytes; replay recomputes them and byte-compares before applying,
    /// the same posture as M11's `sigaction` oldact writeback. `resume_pc` is where the guest
    /// resumes on `sigreturn` — for a fault, the faulting instruction itself, which re-executes.
    ///
    /// M16: `thread` is the **receiving** thread — the one that goes on to run the handler, which
    /// may not be the thread that raised the signal. There are two construction sites and they do
    /// NOT share one story: the RAISE-path construction (in `record_box`'s `__pthread_kill`/`kill`
    /// arm) writes the resolved TARGET — `thread_of_port`'s answer for `__pthread_kill`, the
    /// caller for process-directed `kill` (Task 7) — while the FAULT-path construction
    /// (`record_box`'s `Stop::Fault` arm) always writes `current` and is permanent, since a
    /// hardware fault is always attributed to the thread whose vCPU trapped and has no target to
    /// resolve. See the comment at each construction site for the full reasoning — this doc
    /// intentionally doesn't restate it, so the two can't drift apart. The raiser, when there is
    /// one, is already tagged on the `pthread_kill`/`kill` `Syscall` landmark immediately preceding
    /// this one; on the fault path there is no raiser.
    SignalDelivery {
        sig: u64, si_code: u64, si_addr: u64, handler: u64, resume_pc: u64, writes: Vec<Region>,
        thread: u32,
    },
    /// M54: a successful `execve` (or, from task 4, a `posix_spawn` with `POSIX_SPAWN_SETEXEC`): the process
    /// became another program in place. A FAILED exec is an ordinary `Syscall` landmark carrying the errno.
    ///
    /// `num` and `args` are compared on replay exactly as a `Syscall`'s are. `path` is the path argument as
    /// the guest passed it (`./tgt` stays `./tgt`); replay re-reads it from guest memory and compares. argv
    /// and envp are NOT recorded: both sides read them from guest memory, identical at this landmark.
    /// `image` is the selected slice of the executable (for a `#!` script, the interpreter's) and `script`
    /// the script's first line without its newline, empty when the file is not a script. `dylinker` is the
    /// selected slice of the image's `LC_LOAD_DYLINKER` target. Replay reads no file for an exec: these
    /// bytes are what it loads (spec 3c). `closed` is the guest descriptors exec closed, the host
    /// kernel's own answer (`FD_CLOEXEC`), recorded as any forwarded call's result is.
    ///
    /// `thread` is the caller's tag BEFORE the exec: the table index of the thread that made the call. It is
    /// the eighth `verify_thread` site's input, and after the exec the caller is thread 0 of a new image.
    Exec {
        num: u64, args: [u64; 8], path: Vec<u8>, image: Vec<u8>, script: Vec<u8>, dylinker: Vec<u8>,
        closed: Vec<u32>, thread: u32,
    },
    /// M66: another program answered (a connection a thread is parked on became ready), at a scheduling point. Not a
    /// landmark: it is the host's side of the schedule. `retrace-core`'s `split_wakes` takes these out of the event
    /// list at load, keyed by the number of other events before it, so a debugger position never counts one.
    OutsideWake(OutsideWake),
    /// Another process changed a file the program has mapped `MAP_SHARED` (`retrace-box`, `shared.rs`): the bytes it now
    /// holds, to be put into the guest's memory before the program runs on. Not a landmark, as `OutsideWake` is not:
    /// split out at load, keyed by the number of other events before it.
    OutsideWrite(OutsideWrite),
    /// The registers and the memory at the end of the run, which replay compares its own with (`Digests`). Up to 0.7.0 this was a second
    /// `Snapshot`, with every byte. LAST variant: bincode numbers them.
    FinalMemory { regs: Regs, mem: Vec<Digests> },
}

/// What a piece of memory held, so that it can be compared and not read back: one digest for each `DIGEST_PAGE` bytes from `ipa` on, the last of
/// which may be shorter.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Digests { pub ipa: u64, pub len: u64, pub pages: Vec<[u8; 16]> }

/// How much memory one digest stands for. A difference is found to this: less would make a recording longer (this is 0.4 % of the memory).
pub const DIGEST_PAGE: usize = 4096;

impl Digests {
    pub fn of(ipa: u64, bytes: &[u8]) -> Digests {
        Digests { ipa, len: bytes.len() as u64, pages: bytes.chunks(DIGEST_PAGE).map(digest).collect() }
    }
    /// The offset of the first page of `bytes` that isn't what this was made of. `bytes` are as many as it was.
    pub fn first_difference(&self, bytes: &[u8]) -> Option<usize> {
        assert_eq!(bytes.len() as u64, self.len, "compared with as many bytes as were recorded");
        if self.pages.len() != bytes.len().div_ceil(DIGEST_PAGE) { return Some(0); }
        bytes.chunks(DIGEST_PAGE).zip(&self.pages).position(|(b, d)| digest(b) != *d).map(|n| n * DIGEST_PAGE)
    }
}

/// The first 16 bytes of the SHA-256 of `bytes`, by macOS's own CommonCrypto, or 16 zeros where they are all zero: that is half of an ordinary
/// program's memory, and quicker to see than to hash.
fn digest(bytes: &[u8]) -> [u8; 16] {
    extern "C" { fn CC_SHA256(data: *const u8, len: u32, md: *mut u8) -> *mut u8; }
    if all_zero(bytes) { return [0; 16]; }
    let mut md = [0u8; 32];
    // SAFETY: `data` is valid for `len` bytes, and CC_SHA256 writes 32 bytes to `md`.
    unsafe { CC_SHA256(bytes.as_ptr(), u32::try_from(bytes.len()).expect("a page"), md.as_mut_ptr()); }
    md[..16].try_into().expect("16 of 32 bytes")
}

fn all_zero(bytes: &[u8]) -> bool {
    let mut words = bytes.chunks_exact(64);
    words.all(|w| w.iter().fold(0, |a, b| a | b) == 0) && words.remainder().iter().all(|b| *b == 0)
}

/// See `Event::OutsideWrite`. `after` is the number of other events before it in the recording, so that a moved one
/// is caught; `thread` is the thread that made the last landmark, before the schedule settled. `replaced` is what the
/// guest held where each of `writes` goes, in the same order: replay compares it first, which checks everything up to
/// here and catches a lost event that a later one covers. Not caught: a removed event whose bytes the program itself
/// overwrites before the next one there, without having acted on them; and one moved together with its `after`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OutsideWrite { pub after: u64, pub thread: u32, pub writes: Vec<Region>, pub replaced: Vec<Vec<u8>> }

impl Event {
    /// Is this one of the recorded events that no debugger position counts?
    pub fn is_host_event(&self) -> bool { matches!(self, Event::OutsideWake(_) | Event::OutsideWrite(_)) }
    /// Is this the program's memory, at its start or at its end, and nothing that the program did?
    pub fn is_memory(&self) -> bool { matches!(self, Event::Snapshot { .. } | Event::FinalMemory { .. }) }
}

pub const TRACE_MAGIC: [u8;4] = *b"RT\x00\x1a"; // "RT" + format version 0x001a: the memory at the end of a run is `Event::FinalMemory`, and a page that the file holds already is not written again (`pages.rs`), neither of which an older retrace can read. One with a second `Snapshot` there replays as before, so 0x0018 and 0x0019 are still read (`readable_magic`). 0x0019 was 0.5.2's: a recording may now hold `Event::OutsideWrite` (another process's bytes in a shared file mapping), which an older retrace cannot replay. A 0x0018 recording is a 0x0019 one without that event, so it is still read (`readable_magic`). 0x0018 was M66's: M66 bumped it because a recording now holds outside wakes (when another program answered, at a scheduling point), the host readiness a `kevent`, `poll` or `select` saw, outside parks, and each outside connection's two addresses, so a pre-M66 recording would replay without them. 0x0017 was M65's: M65 bumped it because a recording now carries what replay cannot ask the host about a socket (bound addresses, connect verdicts, accept kinds), in `Event::Syscall`'s new `net`, so a pre-M65 recording would replay without them. It also carries a `NetNote::Parked` landmark, which a blocking socket call that parks its thread leaves (the guest's own `num` and `args`, no return), and `write_nocancel` (397) now raises SIGPIPE through `sigpipe_due` as `write` does, so a pre-M65 recording of an `EPIPE` on it would replay without the signal. 0x0016 was M64's: M64 bumped it for two reasons. Every snapshot's EL1 vector table (and the TLBI stub) now ends in `hvc #2` instead of `hvc #0`, and restore asserts the table equals this build's, so a 0x0015 recording is refused by name rather than at that assert. And an event record's length is a `u64`, so a snapshot over 4 GiB keeps its length (charpente_sim's final snapshot is about 4.8 GB). 0x0015 was M63's: M63 bumped it because a recording may now hold a successful child spawn, a `wait4` of it and a `kill` of it, and a pre-M63 retrace would replay those landmarks into a false divergence (its box has no child to reap or signal, and its pipe model counts a child's bytes as lost). It also changed what a recorded `args` means: a descriptor operand (and dup2's target and F_DUPFD's minimum) is now normalised to its low 32 bits before the landmark is built, so a pre-M63 recording of a call with garbage in the upper half holds the 64-bit value. 0x0014 was M62's: M62 bumped it because `Event::Syscall` gained `clock`, the host ticks the call took, which advances the guest's synthetic clock on record and replay, so a pre-M62 recording replays with a clock it never had. 0x0013 was M59's: M59 bumped it because xzone malloc's deferred-reclamation ring (MIG 4822) is now granted where every earlier retrace refused it, so a pre-M59 recording's 4822 landmark holds a refusal this retrace recomputes as a ring, and replay would diverge at the first malloc instead of being refused by name. 0x0012 was M57's: M57 bumped it for two reasons. The header now carries a host record (the macOS product, build and shared-cache UUID) after the magic, which changes its layout, so a recording replays only on the macOS build that made it. And the guest address space is 40 bits, which moved retrace's L2 page-table array from IPA 0x8000 to `PT_L2_IPA`, so a snapshot's page-table bytes mean something different and a pre-M57 snapshot restored under the new layout would be wrong. 0x0011 was M55's: M55 bumped it because a write that returns `EPIPE` on a guest pipe or socket end raises SIGPIPE, so a pre-M55 recording's `EPIPE` would replay with a signal its recording never took. 0x0010 was M54's: M54 bumped it because a successful exec is an `Event::Exec` carrying the new image, and a pre-M54 recording's exec landmark is the M38 refusal. 0x000f was M53's: M53 bumped it because `readv`, `writev`, `preadv` and `pwritev` are translated (a console `writev` is a console write; a forwarded iovec lands as per-entry writes), so a pre-M53 recording of one holds an EFAULT or a wall where this retrace records the transfer. 0x000e was M52's: M52 bumped it because the synthetic clock moves 5 ticks per timebase read, not 0x2400, so a pre-M52 recording carries a clock whose meaning differs (the clock is regenerated, not recorded, but every recorded timeout, sleep deadline and `gettimeofday` out-parameter was computed against it). 0x000d was M51's: M51 bumped it because `Event::Crash` gained `sig` and J1 changes the ESR a recorded instruction abort carries, so a pre-M51 recording is refused whole. 0x000c was M49's: a translation fault's SignalDelivery frame carries SEGV_ACCERR and the store-exclusive rewrite changes the code bytes a snapshot holds, so a pre-M49 recording would replay into a false divergence. 0x000b was M47's, for `mach_vm_map`'s mask.

// CRC32 (IEEE, the reflected polynomial 0xEDB88320), in tree with no checksum dependency. It runs over every record on
// write and on read, a snapshot of tens of MiB among them, so it uses the processor's `crc32x`, which is this
// polynomial (`crc32cx` is the other one). Every Apple Silicon processor has it.
fn crc32(data: &[u8]) -> u32 {
    // SAFETY: the `crc` feature is part of the `aarch64-apple-darwin` baseline, the only target this builds for.
    unsafe { crc32_hw(data) }
}

#[target_feature(enable = "crc")]
unsafe fn crc32_hw(data: &[u8]) -> u32 {
    use core::arch::aarch64::{__crc32b, __crc32d};
    let mut words = data.chunks_exact(8);
    let mut crc = 0xffff_ffff;
    for w in &mut words { crc = __crc32d(crc, u64::from_le_bytes(w.try_into().expect("8 bytes"))); }
    for &b in words.remainder() { crc = __crc32b(crc, b); }
    !crc
}

/// M57 §3e: the host that made a recording, written once after the magic as a framed record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host { pub product: String, pub build: String, pub cache_uuid: Option<[u8; 16]> }

/// The longest host body a reader will believe.
const HOST_BODY_MAX: usize = 4096;

/// The older formats this retrace still reads: see `TRACE_MAGIC`.
const PRIOR_MAGICS: [[u8;4]; 2] = [*b"RT\x00\x18", *b"RT\x00\x19"];

/// Does `head` begin a recording this retrace reads?
pub fn readable_magic(head: &[u8]) -> bool { head.len() >= 4 && (head[0..4] == TRACE_MAGIC || PRIOR_MAGICS.iter().any(|m| head[0..4] == *m)) }

/// The length of an event record's header: a `u64` body length, then the body's `u32` CRC32. M64: the length
/// was a `u32`, so a final snapshot over 4 GiB wrapped it and was dropped as a torn tail.
pub const FRAME_HEADER_LEN: usize = 12;

/// In a header's length: the body is a packed one (`pages.rs`). No body is that long.
const PACKED: u64 = 1 << 63;

/// An event record's header for a body of `len` bytes with checksum `crc`.
fn event_header(len: u64, crc: u32) -> [u8; FRAME_HEADER_LEN] {
    let mut h = [0u8; FRAME_HEADER_LEN];
    h[0..8].copy_from_slice(&len.to_le_bytes());
    h[8..12].copy_from_slice(&crc.to_le_bytes());
    h
}

/// The host record's frame: u32 length, CRC32, body (bounded by `HOST_BODY_MAX`).
fn frame(body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + body.len());
    v.extend_from_slice(&(body.len() as u32).to_le_bytes());
    v.extend_from_slice(&crc32(body).to_le_bytes());
    v.extend_from_slice(body);
    v
}

/// The host frame of `buf` (magic already checked): the host and the offset just past the frame.
fn host_frame(buf: &[u8]) -> Option<(Host, usize)> {
    if buf.len() < 12 { return None; }
    let len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    if len > HOST_BODY_MAX || 12 + len > buf.len() { return None; }
    let body = &buf[12..12 + len];
    if crc32(body) != crc { return None; }
    let host = bincode::deserialize::<Host>(body).ok()?;
    Some((host, 12 + len))
}

/// M57: where the events start in a whole trace file's bytes (12 + the host body's length), `None` for another
/// magic or a torn host record.
pub fn first_event_offset(bytes: &[u8]) -> Option<usize> {
    if !readable_magic(bytes) { return None; }
    host_frame(bytes).map(|(_, off)| off)
}

/// `at` is how long the file is.
pub struct Writer { inner: BufWriter<File>, events: u64, at: u64, pages: pages::Pages }
impl Writer {
    pub fn create_with_host<P: AsRef<Path>>(path: P, host: &Host) -> io::Result<Writer> {
        let mut inner = BufWriter::new(File::create(path)?);
        inner.write_all(&TRACE_MAGIC)?;
        let host = frame(&bincode::serialize(host).expect("serialize host"));
        inner.write_all(&host)?;
        Ok(Writer { inner, events: 0, at: (TRACE_MAGIC.len() + host.len()) as u64, pages: pages::Pages::default() })
    }
    pub fn create<P: AsRef<Path>>(path: P) -> io::Result<Writer> {
        Self::create_with_host(path, &Host::default())
    }
    pub fn append(&mut self, e: &Event) -> io::Result<()> {
        let (packed, body) = match self.pages.pack(e, self.at + FRAME_HEADER_LEN as u64) {
            Some(body) => (PACKED, body),
            None => (0, bincode::serialize(e).expect("serialize event")),
        };
        // Two writes, so the whole body isn't copied into a second buffer.
        self.inner.write_all(&event_header(body.len() as u64 | packed, crc32(&body)))?;
        self.inner.write_all(&body)?;
        self.at += (FRAME_HEADER_LEN + body.len()) as u64;
        self.inner.flush()?;
        if !e.is_host_event() { self.events += 1; }
        Ok(())
    }
    /// How many events have been appended, host events (`Event::is_host_event`) not counted: the position a replay
    /// holds once it has consumed them all.
    pub fn events(&self) -> u64 { self.events }
}

/// M40: how many times this process has decoded a trace file — every `Reader::open_checked` call,
/// which `Reader::open` delegates to. The debugger's decode-once contract (spec §3e) is asserted
/// against it; it is a count, never a timing.
static DECODES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// M40: see `DECODES`.
pub fn decode_count() -> u64 { DECODES.load(std::sync::atomic::Ordering::Relaxed) }

pub struct Reader;
/// M62: `events` with every `Syscall`'s `clock` zeroed. The recorded clock is the host's own time for a
/// call, so two recordings of one program agree on everything but it; a test that asks whether anything
/// else nondeterministic entered the trace compares through this.
pub fn without_clock(mut events: Vec<Event>) -> Vec<Event> {
    for e in &mut events { if let Event::Syscall { clock, .. } = e { *clock = 0; } }
    events
}

/// The event of a record that isn't packed, which is all of its body: a packed one that has lost its mark goes on after the event, and would be
/// read without its pages. The checksum is the body's, so it doesn't see that.
fn plain(mut body: &[u8]) -> Option<Event> {
    let e = bincode::deserialize_from(&mut body).ok()?;
    body.is_empty().then_some(e)
}

/// What a record is, as far as a reader of the headers alone can want to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Exit, Crash, Signal, FinalMemory, Other }

impl Kind {
    /// An event's bytes begin with its variant's number (bincode), in a packed record too. `the_headers_tell_what_each_record_is` pins these.
    fn of(tag: u32) -> Kind {
        match tag { 2 => Kind::Exit, 3 => Kind::Crash, 4 => Kind::Signal, 9 => Kind::FinalMemory, _ => Kind::Other }
    }
}

impl Reader {
    /// Where each whole record begins and what it is, reading the headers and passing over the bodies. For a recording of this version's own:
    /// one of another format, or none at all, has no records.
    pub fn kinds<P: AsRef<Path>>(path: P) -> io::Result<Vec<(u64, Kind)>> {
        let mut f = io::BufReader::new(File::open(path)?);
        let len = f.get_ref().metadata()?.len();
        // The magic, then the host record: a `u32` length, a CRC and the body.
        let mut head = [0u8; 12];
        f.read_exact(&mut head)?;
        if head[..4] != TRACE_MAGIC { return Ok(Vec::new()); }
        let mut at = 12 + u64::from(u32::from_le_bytes(head[4..8].try_into().expect("4 bytes")));
        // Where the reader is, so that moving on stays within its buffer.
        let mut pos = 12;
        let mut out = Vec::new();
        // An event: a `u64` length, a CRC and the body.
        while at + 16 <= len {
            let mut record = [0u8; 16];
            f.seek_relative(at as i64 - pos as i64)?;
            f.read_exact(&mut record)?;
            pos = at + 16;
            let body = u64::from_le_bytes(record[..8].try_into().expect("8 bytes")) & !PACKED;
            if body < 4 || body > len - at - FRAME_HEADER_LEN as u64 { break; }
            out.push((at, Kind::of(u32::from_le_bytes(record[12..].try_into().expect("4 bytes")))));
            at += FRAME_HEADER_LEN as u64 + body;
        }
        Ok(out)
    }
    pub fn open_checked<P: AsRef<Path>>(path: P) -> io::Result<(Vec<Event>, bool)> {
        DECODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut buf = Vec::new();
        File::open(path)?.read_to_end(&mut buf)?;
        if !readable_magic(&buf) {
            return Ok((Vec::new(), true)); // wrong/absent magic: reject loudly, keep nothing
        }
        let Some((_, mut off)) = host_frame(&buf) else {
            return Ok((Vec::new(), true)); // torn host record: nothing after it can be trusted
        };
        let mut out = Vec::new();
        let mut truncated = false;
        while off + FRAME_HEADER_LEN <= buf.len() {
            let length = u64::from_le_bytes(buf[off..off+8].try_into().unwrap());
            let (packed, len) = (length & PACKED != 0, length & !PACKED);
            let crc = u32::from_le_bytes(buf[off+8..off+12].try_into().unwrap());
            let start = off + FRAME_HEADER_LEN;
            if len > (buf.len() - start) as u64 { truncated = true; break; }        // torn length
            let len = len as usize;
            let body = &buf[start..start+len];
            if crc32(body) != crc { truncated = true; break; }              // torn body
            match if packed { pages::unpack(&buf, start, start + len) } else { plain(body) } {
                Some(e) => out.push(e),
                None => { truncated = true; break; }
            }
            off = start + len;
        }
        if off != buf.len() { truncated = true; }
        Ok((out, truncated))
    }
    /// M57: the host record. `None` for another magic, a torn record or a body over 4096 bytes.
    pub fn host<P: AsRef<Path>>(path: P) -> io::Result<Option<Host>> {
        let mut buf = Vec::new();
        File::open(path)?.take(12 + HOST_BODY_MAX as u64).read_to_end(&mut buf)?;
        if !readable_magic(&buf) { return Ok(None); }
        Ok(host_frame(&buf).map(|(h, _)| h))
    }
    pub fn open<P: AsRef<Path>>(path: P) -> io::Result<Vec<Event>> {
        Ok(Self::open_checked(path)?.0)
    }
    /// M47: why a file that `open_checked` kept nothing from was refused, when the reason is
    /// version skew rather than damage. Its header is an `RT` magic of ANOTHER format version, so a
    /// different retrace wrote it (every older one, since M47's bump changed what a recorded
    /// placement means). Returns a refusal naming both magics. Returns `None` for the current magic
    /// and for anything that is not a 4-byte `RT` header (empty, short, foreign), which stays
    /// `open_checked`'s keep-nothing case. Reads only the header; `open_checked` is unchanged.
    pub fn format_skew<P: AsRef<Path>>(path: P) -> io::Result<Option<String>> {
        let mut h = Vec::with_capacity(4);
        File::open(path)?.take(4).read_to_end(&mut h)?;
        if h.len() < 4 || h[0..2] != TRACE_MAGIC[0..2] || readable_magic(&h) { return Ok(None); }
        Ok(Some(format!(
            r"trace format RT\x{:02x}\x{:02x}, but this retrace reads RT\x{:02x}\x{:02x}: recorded by a different retrace trace format (not torn); record it again with this retrace",
            h[2], h[3], TRACE_MAGIC[2], TRACE_MAGIC[3])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Vec<Event> {
        vec![
            Event::Snapshot { regs: Regs { x:[0;31], pc:0x100000000, sp_el0:0x2000_0000, cpsr:0 },
                              mem: vec![Region{ ipa:0x100000000, bytes: vec![1,2,3,4] }] },
            Event::Syscall { num:3, args:[5,0x100000100,6,0,0,0,0,0], ret:6, ret1: 0, err:false,
                             writes: vec![Region{ ipa:0x100000100, bytes: vec![9,9,9,9,9,9] }],
                             thread: 0, clock: 0x1234, net: None },
            Event::Exit { code:0, thread: 0 },
        ]
    }
    fn addrs() -> ConnAddrs {
        ConnAddrs { local: vec![16, 2, 0x1f, 0x90, 127, 0, 0, 1], peer: vec![16, 2, 0xc3, 0x50, 127, 0, 0, 1] }
    }
    fn hk(fd: u64) -> HostKevent { HostKevent { fd, filter: -1, flags: 0x21, fflags: 7, data: 4096 } }
    /// Every byte counts: of a whole page, of the short last one, and of a page that was all zero. A page is named by where it starts.
    #[test]
    fn a_digest_sees_every_byte_and_names_its_page() {
        let mut was = vec![0u8; 3 * DIGEST_PAGE + 100];
        for (i, b) in was.iter_mut().enumerate() { if i / DIGEST_PAGE != 1 { *b = (i * 7) as u8; } }
        let d = Digests::of(0x4000, &was);
        assert_eq!((d.ipa, d.len, d.pages.len(), d.pages[1]), (0x4000, was.len() as u64, 4, [0; 16]));
        assert!([0, 2, 3].iter().all(|n| d.pages[*n] != [0; 16]), "only the zero page is told by zeros");
        assert_eq!(d.first_difference(&was), None);
        for at in (0..was.len()).step_by(61).chain([DIGEST_PAGE - 1, DIGEST_PAGE, 2 * DIGEST_PAGE - 1, was.len() - 1]) {
            was[at] ^= 1;
            assert_eq!(d.first_difference(&was), Some(at / DIGEST_PAGE * DIGEST_PAGE), "byte {at}");
            was[at] ^= 1;
        }
        // SHA-256 of "abc" begins ba7816bf 8f01cfea 414140de 5dae2223 (FIPS 180-2).
        assert_eq!(digest(b"abc"), [0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23]);
        assert_eq!(Digests::of(0, &[]).first_difference(&[]), None);
        // A record with a page too few is no match, and no panic.
        let short = Digests { pages: d.pages[..3].to_vec(), ..d };
        assert_eq!(short.first_difference(&was), Some(0));
    }

    fn call(writes: Vec<Region>) -> Event {
        Event::Syscall { num: 197, args: [1, 2, 3, 4, 5, 6, 7, 8], ret: 9, ret1: 10, err: false, writes, thread: 3, clock: 0x77, net: None }
    }
    /// Bytes that no other `seed` has in the same place.
    fn bytes(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    }
    const P: usize = 16384;

    /// Pages that come again within a region, in another region, in a later call and out of order; zeros; short ends; a region below a page; an
    /// empty one; and calls that have nothing to pack between them.
    fn with_repeats() -> Vec<Event> {
        let (a, b, c) = (bytes(1, 3 * P), bytes(2, P + 77), bytes(3, 100));
        let mut mixed = a[P..2 * P].to_vec();
        mixed.extend(vec![0; 2 * P]); mixed.extend(&a[..P]); mixed.extend(&b);
        let r = |ipa, bytes: &[u8]| Region { ipa, bytes: bytes.to_vec() };
        vec![
            Event::Snapshot { regs: Regs { x: [7; 31], pc: 1, sp_el0: 2, cpsr: 3 }, mem: vec![r(0x4000, &a), r(0x9000_0000, &[]), r(0x8000_0000, &vec![0; P])] },
            call(vec![r(0x10_0000, &a), r(1, &c), r(0x20_0000, &b)]), call(vec![r(5, &c)]), call(vec![]),
            call(vec![r(0x30_0000, &mixed), r(0x30_0000, &a[1..2 * P + 1])]), call(vec![r(0x40_0000, &a), r(0x50_0000, &vec![0; P + 1])]),
            Event::Exit { code: 0, thread: 0 },
            Event::FinalMemory { regs: Regs { x: [0; 31], pc: 1, sp_el0: 2, cpsr: 3 }, mem: vec![Digests::of(0x4000, &a)] },
        ]
    }
    fn write(name: &str, events: &[Event]) -> std::path::PathBuf {
        let f = named_tempfile(name);
        let mut w = Writer::create(&f).unwrap();
        for e in events { w.append(e).unwrap(); }
        f
    }

    #[test]
    fn a_page_that_came_before_is_read_back_and_not_written_again() {
        let events = with_repeats();
        let f = write("repeats", &events);
        assert_eq!(Reader::open_checked(&f).unwrap(), (events, false));
        // Of the new bytes `a`, `b` and, moved by one, two pages of `a` are written, and a little for everything else.
        let (size, new) = (std::fs::metadata(&f).unwrap().len() as usize, 3 * P + P + 77 + 2 * P + 77);
        assert!((new..new + 3000).contains(&size), "{size} bytes in the file, and {new} are new");
        std::fs::remove_file(&f).ok();
    }

    /// A recording that is cut off anywhere is good up to its last whole record: no record needs a later one.
    #[test]
    fn a_cut_anywhere_keeps_the_records_before_it() {
        let events = with_repeats();
        let f = write("repeatscut", &events);
        let whole = std::fs::read(&f).unwrap();
        let ends: Vec<usize> = Reader::kinds(&f).unwrap().iter().map(|(at, _)| *at as usize).chain([whole.len()]).collect();
        assert_eq!(ends.len(), events.len() + 1);
        for cut in (ends[0]..whole.len()).step_by(997).chain(ends.iter().flat_map(|e| [e - 1, *e])).filter(|c| *c >= ends[0]) {
            std::fs::write(&f, &whole[..cut]).unwrap();
            let n = ends.iter().filter(|e| **e <= cut).count() - 1;
            let (got, torn) = Reader::open_checked(&f).unwrap();
            assert_eq!((got.as_slice(), torn), (&events[..n], !ends.contains(&cut)), "cut at {cut}");
            assert_eq!(Reader::kinds(&f).unwrap().len(), n, "cut at {cut}");
        }
        // A byte that a later record uses too, changed: its own record is refused, and so is all after it.
        let mut bad = whole.clone();
        bad[ends[1] - 1] ^= 1;
        std::fs::write(&f, &bad).unwrap();
        assert_eq!(Reader::open_checked(&f).unwrap(), (vec![], true));
        std::fs::remove_file(&f).ok();
    }

    /// One bit changed: each of every header, and some of every body. What is read is what was written, as far as it goes, and a file of which
    /// anything is missing says so.
    #[test]
    fn a_changed_bit_is_never_read_as_another_recording() {
        let events = with_repeats();
        let f = write("repeatsbit", &events);
        let whole = std::fs::read(&f).unwrap();
        let starts: Vec<usize> = Reader::kinds(&f).unwrap().iter().map(|(at, _)| *at as usize).collect();
        let bits = starts.iter().flat_map(|at| at * 8..(at + FRAME_HEADER_LEN + 4) * 8).chain((starts[0] * 8..whole.len() * 8).step_by(4099));
        for bit in bits {
            let mut bad = whole.clone();
            bad[bit / 8] ^= 1 << (bit % 8);
            std::fs::write(&f, &bad).unwrap();
            let (got, torn) = Reader::open_checked(&f).unwrap();
            assert!(torn && got.len() < events.len() && got == events[..got.len()], "bit {} of byte {}: {} events, torn {torn}", bit % 8, bit / 8, got.len());
        }
        std::fs::remove_file(&f).ok();
    }

    /// A file as 0.5.0 to 0.7.0 wrote it: every record plain, whatever is in it, and a copy of the memory at the end.
    #[test]
    fn a_file_without_packed_records_is_read() {
        let mut events = with_repeats();
        let last = events.len() - 1;
        events[last] = events[0].clone();
        for version in [0x18, 0x19] {
            let mut file = vec![b'R', b'T', 0, version];
            file.extend(frame(&bincode::serialize(&host()).unwrap()));
            for e in &events {
                let body = bincode::serialize(e).unwrap();
                file.extend(event_header(body.len() as u64, crc32(&body)));
                file.extend(&body);
            }
            let f = named_tempfile("plain");
            std::fs::write(&f, &file).unwrap();
            assert_eq!(Reader::open_checked(&f).unwrap(), (events.clone(), false));
            assert_eq!(Reader::host(&f).unwrap(), Some(host()));
            std::fs::remove_file(&f).ok();
        }
    }

    /// A table whose checksum is right and whose places can't be is refused, without a panic.
    #[test]
    fn a_place_outside_the_file_is_refused() {
        let f = write("repeatsbad", &with_repeats()[..1]);
        let whole = std::fs::read(&f).unwrap();
        let at = Reader::kinds(&f).unwrap()[0].0 as usize;
        // The first run's place, which is that of the new bytes, and its length after it.
        let first = (whole.len() - 3 * P) as u64;
        let i = whole.windows(8).position(|w| w == first.to_le_bytes()).expect("the table names where the new bytes are");
        for (field, value) in [(0, first + 1), (0, u64::MAX), (0, 1 << 40), (8, u64::MAX), (8, 1 << 40)] {
            let mut bad = whole.clone();
            bad[i + field..i + field + 8].copy_from_slice(&value.to_le_bytes());
            let crc = crc32(&bad[at + FRAME_HEADER_LEN..]).to_le_bytes();
            bad[at + 8..at + 12].copy_from_slice(&crc);
            std::fs::write(&f, &bad).unwrap();
            assert_eq!(Reader::open_checked(&f).unwrap(), (vec![], true), "{field}: {value:#x}");
        }
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn the_headers_tell_what_each_record_is() {
        let end = |e: Event| vec![with_repeats()[0].clone(), e, with_repeats()[7].clone()];
        for (e, kind) in [(Event::Exit { code: 0, thread: 0 }, Kind::Exit), (Event::Crash { pc: 0, esr: 0, far: 0, sig: 11, thread: 0 }, Kind::Crash),
                          (Event::Signal { sig: 6, pc: 0, thread: 0 }, Kind::Signal), (call(vec![Region { ipa: 0, bytes: bytes(4, P) }]), Kind::Other)] {
            let f = write("kinds", &end(e));
            assert_eq!(Reader::kinds(&f).unwrap().iter().map(|(_, k)| *k).collect::<Vec<_>>(), [Kind::Other, kind, Kind::FinalMemory]);
            std::fs::remove_file(&f).ok();
        }
    }

    #[test]
    fn recordings_of_the_two_formats_before_are_read() {
        for (v, read) in [(0x17, false), (0x18, true), (0x19, true), (0x1a, true), (0x1b, false)] {
            assert_eq!(readable_magic(&[b'R', b'T', 0, v]), read, "{v:#x}");
        }
    }

    #[test]
    fn an_outside_wake_and_the_new_notes_round_trip() {
        let notes = [
            NetNote::OutsideParked { sent: 0 },
            NetNote::OutsideParked { sent: 65536 },
            NetNote::Kevents { events: vec![hk(5), hk(6)] },
            NetNote::Kevents { events: vec![] },
            NetNote::Polled { revents: vec![(5, 1), (7, 0x11)] },
        ];
        let mut evs: Vec<Event> = notes.iter().cloned().map(|n| Event::Syscall {
            num: 363, args: [3, 0, 0, 0, 0, 0, 0, 0], ret: 0, ret1: 0, err: false, writes: vec![],
            thread: 0, clock: 0, net: Some(n) }).collect();
        evs.push(Event::OutsideWake(OutsideWake {
            thread: 2, clock: 0xabcd, at: WakeAt::Entry,
            ready: vec![
                WakeReady::Fd { fd: 5, revents: 1 },
                WakeReady::Kqueue { kq: 4, events: vec![hk(5)] },
                WakeReady::Poll { thread: 1, revents: vec![(5, 1), (6, 4)] },
            ] }));
        evs.push(Event::OutsideWake(OutsideWake { thread: 0, clock: 1, at: WakeAt::Idle { pass: 3 }, ready: vec![] }));
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in &evs { w.append(e).unwrap(); }
        drop(w);
        assert_eq!(Reader::open(&f).unwrap(), evs);
    }
    #[test]
    fn a_syscall_with_a_net_note_round_trips() {
        let notes = [
            NetNote::Connect(ConnectVerdict::InProgram { listener: 3 }),
            NetNote::Connect(ConnectVerdict::Refused),
            NetNote::Connect(ConnectVerdict::Outside { conn: addrs() }),
            NetNote::Bound { addr: vec![16, 2, 0x1f, 0x90, 127, 0, 0, 1] },
            NetNote::Accepted(AcceptFrom::InProgram),
            NetNote::Accepted(AcceptFrom::Outside { conn: addrs() }),
            NetNote::Parked,
        ];
        let evs: Vec<Event> = notes.iter().cloned().map(|n| Event::Syscall {
            num: 30, args: [3, 0, 0, 0, 0, 0, 0, 0], ret: 0, ret1: 0, err: false, writes: vec![],
            thread: 0, clock: 0, net: Some(n) }).collect();
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in &evs { w.append(e).unwrap(); }
        drop(w);
        assert_eq!(Reader::open(&f).unwrap(), evs);
    }
    #[test]
    fn wrong_version_is_rejected() {
        let f = tempfile();
        std::fs::write(&f, b"XX\x00\x01some garbage").unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert!(got.is_empty());
    }
    #[test]
    fn rejects_prior_format_version() {
        // A genuine prior-version trace (RT\x00\x02, RT\x00\x09 that M38's `ret1` bump retired,
        // and the immediately-prior RT\x00\x0a that M47's `mach_vm_map` mask bump retired) with an
        // otherwise well-formed, correctly CRC'd record: proves rejection is by MAGIC, not by
        // CRC/framing.
        for prior_magic in [b"RT\x00\x02", b"RT\x00\x09", b"RT\x00\x0a"] {
            let f = tempfile();
            let body = b"plausible record body bytes";
            let crc = crc32(body);
            let mut bytes = Vec::new();
            bytes.extend_from_slice(prior_magic);
            bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&crc.to_le_bytes());
            bytes.extend_from_slice(body);
            std::fs::write(&f, &bytes).unwrap();
            let (got, truncated) = Reader::open_checked(&f).unwrap();
            assert!(truncated, "magic {prior_magic:?} must be rejected");
            assert!(got.is_empty(), "magic {prior_magic:?} must keep nothing");
        }
    }
    #[test]
    fn a_frame_header_carries_a_length_past_four_gib() {
        let h = event_header(5u64 << 30, 0xdead_beef);
        assert_eq!(h.len(), FRAME_HEADER_LEN);
        assert_eq!(u64::from_le_bytes(h[0..8].try_into().unwrap()), 5u64 << 30);
        assert_eq!(u32::from_le_bytes(h[8..12].try_into().unwrap()), 0xdead_beef);
    }
    #[test]
    fn a_length_past_the_file_is_torn_not_misread() {
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        w.append(&sample()[0]).unwrap();
        drop(w);
        let mut bytes = std::fs::read(&f).unwrap();
        let body = [7u8; 100];
        bytes.extend_from_slice(&event_header(5u64 << 30, crc32(&body)));
        bytes.extend_from_slice(&body);
        std::fs::write(&f, &bytes).unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert_eq!(got, sample()[..1].to_vec());
        // A length of u64::MAX must not overflow the bounds check.
        let mut bytes = std::fs::read(&f).unwrap();
        bytes.truncate(bytes.len() - FRAME_HEADER_LEN - 100);
        bytes.extend_from_slice(&event_header(u64::MAX, crc32(&body)));
        bytes.extend_from_slice(&body);
        std::fs::write(&f, &bytes).unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert_eq!(got, sample()[..1].to_vec());
    }
    #[test]
    fn roundtrip() {
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in sample() { w.append(&e).unwrap(); }
        drop(w);
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(!truncated);
        assert_eq!(got, sample());
    }
    #[test]
    fn torn_tail_recovers_prefix() {
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in sample() { w.append(&e).unwrap(); }
        drop(w);
        // Corrupt the last byte on disk: the final record must be rejected, prefix kept.
        let mut bytes = std::fs::read(&f).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        std::fs::write(&f, &bytes).unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert_eq!(got, sample()[..2].to_vec()); // Exit record dropped
    }
    fn crash_sample() -> Vec<Event> {
        vec![
            Event::Snapshot { regs: Regs { x:[0;31], pc:0x100000000, sp_el0:0x2000_0000, cpsr:0 },
                              mem: vec![Region{ ipa:0x100000000, bytes: vec![1,2,3,4] }] },
            Event::Crash { pc: 0x100000010, esr: 0x92000005, far: 0x4000DEAD0000, sig: 11, thread: 0 },
            Event::Snapshot { regs: Regs { x:[0;31], pc:0x100000010, sp_el0:0x2000_0000, cpsr:0 },
                              mem: vec![Region{ ipa:0x100000000, bytes: vec![1,2,3,9] }] },
        ]
    }
    #[test]
    fn crash_roundtrip() {
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in crash_sample() { w.append(&e).unwrap(); }
        drop(w);
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(!truncated);
        assert_eq!(got, crash_sample());
    }
    #[test]
    fn rejects_v3_traces() {
        // The M6 magic bump: a well-formed 0x03-era trace must be rejected wholesale.
        let f = tempfile();
        let body = b"plausible record body bytes";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RT\x00\x03");
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&crc32(body).to_le_bytes());
        bytes.extend_from_slice(body);
        std::fs::write(&f, &bytes).unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert!(got.is_empty());
    }
    #[test]
    fn torn_crash_tail_recovers_prefix() {
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        for e in crash_sample() { w.append(&e).unwrap(); }
        drop(w);
        let mut bytes = std::fs::read(&f).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        std::fs::write(&f, &bytes).unwrap();
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(truncated);
        assert_eq!(got, crash_sample()[..2].to_vec()); // torn final Snapshot dropped, Crash kept
    }
    #[test]
    fn signal_event_round_trips() {
        let p = named_tempfile("sigev");
        let mut w = Writer::create(&p).unwrap();
        w.append(&Event::Signal { sig: 6, pc: 0x1_0000, thread: 0 }).unwrap();
        drop(w);
        let (events, torn) = Reader::open_checked(&p).unwrap();
        assert!(!torn);
        assert_eq!(events.len(), 1);
        match &events[0] {
            Event::Signal { sig, pc, thread } => {
                assert_eq!(*sig, 6);
                assert_eq!(*pc, 0x1_0000);
                assert_eq!(*thread, 0);
            }
            other => panic!("expected Signal, got {other:?}"),
        }
        std::fs::remove_file(&p).ok();
    }

    // M11's magic assertion moved to `magic_bumped_for_the_m24_trampoline_vector_padding`, renamed
    // at each bump since (now `magic_bumped_for_m51s_crash_signal`). What is left here is the
    // half that does not go stale: a v4 trace stays rejected.
    #[test]
    fn rejects_v4_traces() {
        let p = named_tempfile("oldmagic");
        std::fs::write(&p, b"RT\x00\x04junkjunk").unwrap();
        let (events, torn) = Reader::open_checked(&p).unwrap();
        assert!(torn, "a v4 trace must be rejected, not misparsed");
        assert!(events.is_empty());
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn signal_delivery_round_trips_through_the_writer_and_reader() {
        let p = named_tempfile("sigdeliv");
        let ev = Event::SignalDelivery {
            sig: 11,
            si_code: 1,
            si_addr: 0xdead_0000,
            handler: 0x1_0000,
            resume_pc: 0x2_0000,
            writes: vec![Region { ipa: 0x7000_0000, bytes: vec![1, 2, 3, 4] }],
            thread: 0,
        };
        {
            let mut w = Writer::create(&p).unwrap();
            w.append(&ev).unwrap();
        }
        let (evs, torn) = Reader::open_checked(&p).unwrap();
        assert!(!torn);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0], ev);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn the_magic_is_0x1a() {
        // M24: the trampoline page's vector padding changed from `UDF #0` to `hvc #1` (M23),
        // which is snapshot *content*, not `Event` shape — a pre-M24 snapshot is not merely
        // older, it means something different at the bytes `Box_::restore` re-applies. Two
        // tests, because "forgot to bump" and "bumped to the wrong value" are different mistakes.
        // M38: `Event::Syscall` gained `ret1`; a pre-M38 record deserialises with its fields
        // shifted, so the version, not the CRC, is what refuses it.
        // M47: `mach_vm_map`'s alignment mask is honoured, the M24 kind of change — no shape
        // moved, but a pre-M47 recording's placements are no longer what replay recomputes, so it
        // would replay as a false divergence at its first masked map instead of being refused.
        // M49: F4 changes a translation fault's frame (si_code 2, not 1) and X3 changes staged code
        // bytes, the M24 kind of change, so a pre-M49 recording is refused, not replayed into a
        // false divergence.
        // M51: `Event::Crash` gained `sig` (a shape change, the M38 kind), and J1 rewrites a recorded
        // instruction abort's IFSC (the M24 kind).
        // M52: the synthetic clock's stride moved from 0x2400 to 5 ticks per timebase read, so what a
        // recording's clock-derived values mean changed (the M24 kind of change).
        // M53: the iovec calls are translated (a console writev prints, a forwarded one lands its entries).
        // M54: a successful exec is an `Event::Exec` carrying the new image.
        // M55: a write's EPIPE on a guest end raises SIGPIPE, so a pre-M55 recording replays with a signal it never took.
        // M57: a host record follows the magic, and the 40-bit IPA moved the page tables a snapshot holds.
        // M59: the deferred-reclamation ring is granted, so a pre-M59 4822 landmark would diverge.
        // M63: a recording may hold a child spawn, its wait4 and its kill, which a pre-M63 retrace would replay into a false divergence.
        // M64: every snapshot's vector table ends in `hvc #2`, so a 0x0015 recording is refused by name.
        // M65: a recording carries socket notes (bound addresses, connect verdicts, accept kinds).
        // M66: a recording carries outside wakes, host readiness, outside parks and each outside connection's addresses.
        // 0x0019: another process's bytes in a shared file mapping are events of their own; 0x0018 recordings are still read.
        // A recording ends in digests of the memory; 0x0018 and 0x0019 recordings, which end in a copy, are still read.
        assert_eq!(TRACE_MAGIC, *b"RT\x00\x1a");
    }

    fn host() -> Host { Host { product: "27.2".into(), build: "26B123".into(), cache_uuid: Some([0x11; 16]) } }

    #[test]
    fn the_host_record_has_this_byte_layout() {
        let f = named_tempfile("hostlayout");
        drop(Writer::create_with_host(&f, &host()).unwrap());
        let bytes = std::fs::read(&f).unwrap();
        let mut body = Vec::new();
        body.extend_from_slice(&4u64.to_le_bytes()); body.extend_from_slice(b"27.2");
        body.extend_from_slice(&6u64.to_le_bytes()); body.extend_from_slice(b"26B123");
        body.push(1); body.extend_from_slice(&[0x11; 16]);
        assert_eq!(body.len(), 43);
        let mut want = b"RT\x00\x1a".to_vec();
        want.extend_from_slice(&43u32.to_le_bytes());
        want.extend_from_slice(&crc32(&body).to_le_bytes());
        want.extend_from_slice(&body);
        assert_eq!(bytes, want);
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn the_host_record_round_trips_and_open_checked_skips_it() {
        let f = named_tempfile("hostrt");
        let mut w = Writer::create_with_host(&f, &host()).unwrap();
        for e in sample() { w.append(&e).unwrap(); }
        drop(w);
        let (got, torn) = Reader::open_checked(&f).unwrap();
        assert!(!torn);
        assert_eq!(got, sample());
        assert_eq!(Reader::host(&f).unwrap(), Some(host()));
        let bytes = std::fs::read(&f).unwrap();
        assert_eq!(first_event_offset(&bytes), Some(12 + 43));
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn a_torn_host_record_keeps_nothing() {
        let f = named_tempfile("hosttorn");
        let mut w = Writer::create_with_host(&f, &host()).unwrap();
        for e in sample() { w.append(&e).unwrap(); }
        drop(w);
        let mut bytes = std::fs::read(&f).unwrap();
        bytes[20] ^= 0xff;
        std::fs::write(&f, &bytes).unwrap();
        assert_eq!(Reader::open_checked(&f).unwrap(), (vec![], true));
        assert_eq!(Reader::host(&f).unwrap(), None);
        assert_eq!(first_event_offset(&bytes), None);
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn a_pre_m57_trace_is_refused_by_name() {
        let f = named_tempfile("prem57");
        std::fs::write(&f, b"RT\x00\x11rest-of-a-pre-M57-trace").unwrap();
        let msg = Reader::format_skew(&f).unwrap().expect("skew");
        assert!(msg.contains(r"RT\x00\x11") && msg.contains(r"RT\x00\x1a"), "{msg}");
        assert_eq!(Reader::host(&f).unwrap(), None);
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn another_format_version_is_refused_by_name_not_as_torn() {
        // M47: the bump exists so a pre-M47 recording is refused AS AN OLDER FORMAT. "Torn" would
        // misreport it as corruption, as the divergence it replaced misreported it as
        // nondeterminism. An `RT` header of another version must name both magics. The current
        // magic, an empty or short file and a foreign header are not version skew; they stay
        // `open_checked`'s keep-nothing case.
        let p = named_tempfile("skewmagic");
        std::fs::write(&p, b"RT\x00\x0arest-of-a-pre-M47-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect("an older RT magic is version skew");
        let current = format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3]);
        assert!(msg.contains(r"RT\x00\x0a") && msg.contains(&current) && msg.contains("different"),
            "the refusal must name both magics and say the format differs: {msg}");
        for not_skew in [&b""[..], b"RT\x00", b"XX\x00\x01junk", &TRACE_MAGIC[..]] {
            std::fs::write(&p, not_skew).unwrap();
            assert_eq!(Reader::format_skew(&p).unwrap(), None, "{not_skew:?} is not version skew");
        }
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_pre_m49_trace_is_refused_by_name() {
        // M49's bump: an M47 or M48 recording (RT\x00\x0b) carries SEGV_MAPERR in its fault frames
        // and unrewritten store-exclusives in its snapshots, so replay would diverge on it. It is
        // refused as an older format, naming both magics.
        let p = named_tempfile("m47magic");
        std::fs::write(&p, b"RT\x00\x0brest-of-a-pre-M49-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect(r"a pre-M49 RT\x00\x0b header is version skew");
        assert!(msg.contains(r"RT\x00\x0b") && msg.contains(&format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3])), "{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_pre_m51_trace_is_refused_by_name() {
        // M51's bump: an M49 or M50 recording (RT\x00\x0c) has no `sig` in its `Crash`, so it would
        // deserialise with the thread tag read as the signal. It is refused as an older format.
        let p = named_tempfile("m50magic");
        std::fs::write(&p, b"RT\x00\x0crest-of-a-pre-M51-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect(r"a pre-M51 RT\x00\x0c header is version skew");
        assert!(msg.contains(r"RT\x00\x0c") && msg.contains(&format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3])), "{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_pre_m52_trace_is_refused_by_name() {
        // M52's bump: an M51 recording (RT\x00\x0d) was made on a clock that moved 0x2400 ticks per
        // read, so replay would diverge on it. It is refused as an older format, naming both magics.
        let p = named_tempfile("m51magic");
        std::fs::write(&p, b"RT\x00\x0drest-of-a-pre-M52-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect(r"a pre-M52 RT\x00\x0d header is version skew");
        assert!(msg.contains(r"RT\x00\x0d") && msg.contains(&format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3])), "{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_pre_m53_trace_is_refused_by_name() {
        // M53's bump: an M52 recording (RT\x00\x0e) holds an EFAULT where a `writev` was forwarded
        // untranslated, and a wall where a `readv` was refused. It is refused as an older format.
        let p = named_tempfile("m52magic");
        std::fs::write(&p, b"RT\x00\x0erest-of-a-pre-M53-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect(r"a pre-M53 RT\x00\x0e header is version skew");
        assert!(msg.contains(r"RT\x00\x0e") && msg.contains(&format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3])), "{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_pre_m54_trace_is_refused_by_name() {
        // M54's bump: an M53 recording (RT\x00\x0f) holds the M38 refusal where an exec landmark now carries
        // the new image, so it would replay into a false divergence. It is refused as an older format.
        let p = named_tempfile("m53magic");
        std::fs::write(&p, b"RT\x00\x0frest-of-a-pre-M54-trace").unwrap();
        let msg = Reader::format_skew(&p).unwrap().expect(r"a pre-M54 RT\x00\x0f header is version skew");
        assert!(msg.contains(r"RT\x00\x0f") && msg.contains(&format!(r"RT\x{:02x}\x{:02x}", TRACE_MAGIC[2], TRACE_MAGIC[3])), "{msg}");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn an_exec_event_round_trips() {
        let e = Event::Exec { num: 59, args: [0x1000, 0x2000, 0x3000, 0, 0, 0, 0, 0], path: b"./tgt".to_vec(),
            image: vec![0xcf, 0xfa, 0xed, 0xfe, 1, 2, 3], script: b"#!/bin/echo hi".to_vec(), dylinker: vec![9; 40],
            closed: vec![4, 11], thread: 1 };
        let f = tempfile();
        let mut w = Writer::create(&f).unwrap();
        w.append(&e).unwrap();
        drop(w);
        let (got, truncated) = Reader::open_checked(&f).unwrap();
        assert!(!truncated);
        assert_eq!(got, vec![e]);
    }

    #[test]
    fn a_trace_written_with_the_old_magic_is_rejected_whole() {
        let p = named_tempfile("v6magic");
        std::fs::write(&p, b"RT\x00\x06rest-of-a-v6-trace").unwrap();
        let (evs, rejected) = Reader::open_checked(&p).unwrap();
        assert!(evs.is_empty() && rejected, "a v6 trace must be rejected, not half-read");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn a_trace_written_with_the_previous_magic_is_rejected_whole() {
        // The M24 bump: the immediately-prior (v8, M16) magic must be rejected wholesale, not
        // misparsed as if the trampoline page's vector padding were still `UDF #0`.
        let p = named_tempfile("v8magic");
        std::fs::write(&p, b"RT\x00\x08rest-of-a-trace-that-will-never-be-read").unwrap();
        let (evs, rejected) = Reader::open_checked(&p).unwrap();
        assert!(evs.is_empty() && rejected,
            "a magic mismatch must keep NOTHING, not misparse the tail");
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn the_four_new_thread_tags_round_trip() {
        let evs = vec![
            Event::Exit { code: 7, thread: 3 },
            Event::Crash { pc: 0x1000, esr: 0x24, far: 0x2000, sig: 10, thread: 1 },
            Event::Signal { sig: 6, pc: 0x3000, thread: 2 },
            Event::SignalDelivery { sig: 30, si_code: 0x10001, si_addr: 0, handler: 0x4000,
                                    resume_pc: 0x5000, writes: vec![], thread: 1 },
        ];
        let p = named_tempfile("landmark-threads-rt");
        {
            let mut w = Writer::create(&p).unwrap();
            for e in &evs { w.append(e).unwrap(); }
        }
        assert_eq!(Reader::open(&p).unwrap(), evs);
        std::fs::remove_file(&p).ok();
    }

    /// The definition, a bit at a time: what `crc32` was, and what it must still equal, since recordings on disk carry it.
    fn crc32_by_bits(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 { crc = (crc >> 1) ^ (0xedb8_8320 & (!(crc & 1)).wrapping_add(1)); }
        }
        !crc
    }

    #[test]
    fn crc32_is_the_ieee_checksum_at_every_length_and_offset() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let data: Vec<u8> = (0..1_000_003u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for offset in 0..8 {
            for len in 0..=64 {
                let part = &data[offset..offset + len];
                assert_eq!(crc32(part), crc32_by_bits(part), "{len} bytes at offset {offset}");
            }
        }
        assert_eq!(crc32(&data), crc32_by_bits(&data));
    }

    fn named_tempfile(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        // Deterministic per-test name; no clock/RNG (deny-list). The tag keeps these from
        // colliding with `tempfile()`, which reuses one path per process.
        p.push(format!("retrace-trace-test-{tag}-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn tempfile() -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        // Deterministic per-test name; no clock/RNG (deny-list).
        p.push(format!("retrace-trace-test-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }
}
