pub mod machmsg;
pub mod symbols;
mod exec;

/// M65 D9: the stream log's types, for the debugger's index pass.
pub use retrace_box::gkq::{StreamKey, StreamOp};
pub use retrace_box::canon_addr;
use std::path::Path;
use retrace_box::{ExecRefusal, SpawnFail};
use std::rc::Rc;
use retrace_box::{Box_, FaultAction, HostEvents, HostRevents, Park, ParkVerdict, Stage2, Stop};
use retrace_trace::{Writer, Event, OutsideWake, OutsideWrite, Region, NetNote};
use std::collections::{BTreeMap, BTreeSet};
use retrace_arch::{wall, Unsupported, WallCategory, SYS_EXIT};
pub use retrace_box::thread::{BlockReason, ThreadState, ThreadCtx};
pub use retrace_box::{Excl, SetBy};
pub use retrace_box::EXE_BASE;
pub use retrace_box::{hypervisor_check, ipa_check, DEFAULT_CACHE_PATH};
pub use retrace_box::Stream;
pub use retrace_box::{start_args_bytes, START_ARGS_LIMIT};

/// One of retrace's own lines on its stderr (a `refused:` line). A reader that went away is not
/// retrace's failure, so a failed write is dropped rather than panicking, as `eprintln!` would (FW-4);
/// the same discipline as the CLI's `say`.
fn say_err(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// M15: one row of the debugger's thread listing.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadSummary { pub tid: u32, pub state: ThreadState, pub is_current: bool }

// mmap flag bit: set => anonymous (M1's guest_mmap path); clear => file-backed (Task 8's
// anon-staged path — dyld maps the shared cache + dylibs this way).
const MAP_ANON: u64 = 0x1000;

// dyld's inline `__mac_syscall("Sandbox", ...)` loads this magic value into x16 (movz x16,
// #0x8000,lsl#16) — NOT a normal syscall selector. Only a platform binary (real dyld) may issue
// it; a normal process — and our forwarder — takes SIGSEGV. So it is synthesized, never forwarded.
const MAC_SYSCALL_MAGIC: u64 = 0x8000_0000;
// BSD syscall: dyld asks the kernel for the base of an already-mapped shared cache region. We
// force it to fail so dyld takes the DYLD_SHARED_REGION=private path and maps the cache file
// itself (through our anon-staged file-mmap), instead of using the host's kernel-mapped shared
// region, which lives in retrace's address space and is not in the guest's stage-2.
// Mach vm traps (negative x16). dyld uses these to manage its OWN address space; they must act on
// GUEST memory, never be forwarded to the host task (whose address space is retrace's own). We
// intercept them and allocate/free/relabel guest IPAs, exactly like the BSD mmap special cases.
const MACH_VM_ALLOCATE:   u64 = (-10i64) as u64; // _kernelrpc_mach_vm_allocate_trap(target,&addr,size,flags)
const MACH_VM_DEALLOCATE: u64 = (-12i64) as u64; // _kernelrpc_mach_vm_deallocate_trap(target,addr,size)
const MACH_VM_PROTECT:    u64 = (-14i64) as u64; // _kernelrpc_mach_vm_protect_trap(target,addr,size,setmax,prot)
const MACH_VM_MAP:        u64 = (-15i64) as u64; // _kernelrpc_mach_vm_map_trap(target,&addr,size,mask,flags,prot)
const MACH_MSG2: u64 = (-47i64) as u64; // mach_msg2_trap(data, options, bits|send_size, dest|reply, voucher|id, desc|rcv_name, rcv_size|prio, timeout)
const MACH_TASK_SELF: u64 = (-28i64) as u64; // task_self_trap: its result names the guest's task port
use retrace_arch::VM_FLAGS_ANYWHERE;
const PROT_EXEC:          u64 = 0x4;

// Extract (address-pointer, size, mask, flags, cur_prot) for an anonymous mach_vm_map/allocate
// trap. `mask` is mach_vm_map's alignment mask (Box_::guest_vm_map_masked); allocate has none.
fn vm_map_args(num: u64, args: &[u64; 8]) -> (u64, u64, u64, u64, u64) {
    if num == MACH_VM_MAP { (args[1], args[2], args[3], args[4], args[5]) }
    else                  { (args[1], args[2], 0, args[3], 0x3 /*RW*/) } // allocate: always RW anon
}

/// True if this `sysctl` is `{CTL_KERN, KERN_USRSTACK64}` — a 2-element mib read out of guest
/// memory. Shared by record and replay so both classify the trap identically (symmetry rule 1);
/// the read is `read_guest_checked` so an unreadable/partial mib is simply "not our mib" (it
/// forwards like every other sysctl) rather than a panic.
fn is_usrstack64_mib(b: &retrace_box::Box_, args: [u64; 8]) -> bool {
    if args[1] != 2 { return false; }
    let Some(raw) = b.read_guest_checked(args[0], 8) else { return false };
    let name0 = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let name1 = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    name0 == retrace_arch::CTL_KERN && name1 == retrace_arch::KERN_USRSTACK64
}

/// How a recorded (or replayed) run ended: a clean exit, or a guest synchronous fault (M6). The
/// triple is deterministic — identical guest state faults identically — so replay byte-compares it.
/// M50: not `Copy`, since it can carry a wall's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Exit { code: u64 },
    /// M6: a guest synchronous fault. M51 §3c: `sig` is what the process died of (the recorded
    /// `Event::Crash.sig`), and `site` is where its pc is, for the closing line (`symbols::crash_site`).
    Crash { pc: u64, esr: u64, far: u64, sig: u64, site: String },
    /// M11: terminated by a signal the guest raised on itself, whose disposition resolved to the
    /// default fatal action. Terminal in the same shape M6 gave a fault.
    Signal { sig: u64 },
    /// M50 (spec §3b, C1): the recording stopped at a wall. The trace has every landmark before it
    /// and no terminal event; the summary carries the guest's output up to the wall. Record only, and the
    /// debugger's `ReplaySession::advance_or_end` (M66, D9): the end of a recording that stopped at a wall.
    Refused(Unsupported),
    /// M50 (C2): replay reached the end of a recording that has no terminal event, which stopped
    /// there at a wall or because its recorder was killed. The string says where: the wall's `what`
    /// when replay met the wall there itself, else `landmark <n> (pc <hex>)`. Replay only.
    Incomplete(String),
}

/// M51 §3c (R7): the one line retrace prints after a program killed by a signal, on record and on
/// replay, after the program's output. `None` for an outcome that is not a death by signal.
pub fn closing_line(o: &Outcome) -> Option<String> {
    match o {
        Outcome::Crash { pc, esr, far, sig, site } => {
            let what = match (esr >> 26) & 0x3f {
                0x3c => format!("brk at pc {pc:#x}"),
                0x00 | 0x0e => format!("undefined instruction at pc {pc:#x}"),
                0x22 => format!("misaligned pc {pc:#x}"),
                0x26 => format!("misaligned stack pointer at pc {pc:#x}"),
                _ => format!("fault at {far:#x}, pc {pc:#x}"),
            };
            let at = if site.is_empty() { String::new() } else { format!(" in {site}") };
            Some(format!("retrace: the program was killed by {} ({what}{at})", retrace_arch::signal_name(*sig)))
        }
        Outcome::Signal { sig } => Some(format!("retrace: the program was killed by {}", retrace_arch::signal_name(*sig))),
        _ => None,
    }
}

/// The closing line's place for a crash at `pc`, from the final snapshot record appends after it.
fn crash_site_of(final_snap: &Event, pc: u64, shared_region_end: u64) -> String {
    match final_snap {
        Event::Snapshot { mem, .. } => symbols::crash_site(mem, pc, shared_region_end),
        _ => String::new(),
    }
}

/// `fall_throughs` is the EL1 vector fall-through count (M23 t1/t2). It is carried out here rather
/// than into the trace on purpose: an `Event` variant would renumber every landmark, which
/// `Event::Sched`'s removal settled. `Box_::run()` is shared by record and replay, so each side
/// computes its own and the GATE compares the two — no single process holds both numbers.
///
/// M51 §3e: `stdout` and `stderr` are the program's two console streams, kept apart.
///
/// M63b: `children` are the child processes started under their own recorders (`record --children`), `unrecorded`
/// the ones that ran natively with their reasons; both empty unless the recording asked for children.
pub struct RecordSummary { pub stdout: Vec<u8>, pub stderr: Vec<u8>, pub outcome: Outcome, pub events: usize,
                           pub fall_throughs: u64, pub children: Vec<RecordedChild>,
                           pub unrecorded: Vec<Unrecorded> }

/// M51 §3e: somewhere the program's console writes go as it makes them. The CLI's prints them on
/// retrace's own stdout and stderr; a test passes none and reads the summary's copies.
pub trait OutputSink {
    fn write(&mut self, stream: Stream, bytes: &[u8]);
}

/// M63b: what `record --children` configures and reports, re-exported for the CLI.
pub use retrace_box::{ChildRecording, RecordedChild, Unrecorded};

/// M51: what a caller adds to a recording beyond the program and its arguments. `Default` is what
/// `record` and `record_dynamic` pass: no live output, so the summary alone carries it.
#[derive(Default)]
pub struct RecordOpts {
    /// Where the program's console writes go as it makes them (§3e). None captures them only.
    pub sink: Option<Box<dyn OutputSink>>,
    /// The program's environment (§3f), each entry one raw `name=value`, in order. The static
    /// `record` path has none: its programs are the repo's own assembly fixtures.
    pub envp: Vec<Vec<u8>>,
    /// M63b: record the program's own child binaries as traces of their own (record only; the parent's trace
    /// and replay do not depend on it).
    pub children: Option<ChildRecording>,
}

/// M51 §3e: one side's console output, record's or replay's. Both streams are captured, and each
/// write is passed to the sink, if there is one, as it lands. Record's console arm and replay's
/// mirror both write here, through the stream `Box_::console_write_stream` names.
#[derive(Default)]
struct Console {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    sink: Option<Box<dyn OutputSink>>,
}

impl Console {
    fn write(&mut self, stream: Stream, bytes: &[u8]) {
        match stream {
            Stream::Stdout => self.stdout.extend_from_slice(bytes),
            Stream::Stderr => self.stderr.extend_from_slice(bytes),
        }
        if let Some(s) = &mut self.sink { s.write(stream, bytes); }
    }
}

pub fn record(loaded: &retrace_guest::Loaded, trace_path: &Path) -> Result<RecordSummary, String> {
    record_opts(loaded, trace_path, RecordOpts::default())
}

/// M51: `record`, with a live sink.
pub fn record_opts(loaded: &retrace_guest::Loaded, trace_path: &Path, opts: RecordOpts) -> Result<RecordSummary, String> {
    record_box(Box_::load(loaded), trace_path, opts.sink, opts.children)
}

/// Dynamic record: run the exe through real dyld (mapped via `load_dynamic`) and record. Same
/// record loop as the static path — dyld's syscalls/mach-traps flow through the shared engine.
pub fn record_dynamic(exe: &retrace_guest::Loaded, dyld: &retrace_guest::Loaded, argv: &[String],
                      trace_path: &Path) -> Result<RecordSummary, String> {
    record_dynamic_opts(exe, dyld, argv, trace_path, RecordOpts::default())
}

/// M51: `record_dynamic`, with a live sink.
pub fn record_dynamic_opts(exe: &retrace_guest::Loaded, dyld: &retrace_guest::Loaded, argv: &[String],
                           trace_path: &Path, opts: RecordOpts) -> Result<RecordSummary, String> {
    record_box(Box_::load_dynamic_env(exe, dyld, argv, &opts.envp), trace_path, opts.sink, opts.children)
}

/// M63b: `record_dynamic_opts` with dyld's `executable_path=` apart from `argv[0]` (`record --argv0`).
pub fn record_dynamic_exec_opts(exe: &retrace_guest::Loaded, dyld: &retrace_guest::Loaded, argv: &[String],
                                exec_path: &str, trace_path: &Path, opts: RecordOpts) -> Result<RecordSummary, String> {
    record_box(Box_::load_dynamic_env_at(exe, dyld, argv, &opts.envp, exec_path.as_bytes()), trace_path, opts.sink, opts.children)
}

/// M16 Task 9: the decision made about a thread's pending set at an unmask (`sigprocmask`/
/// `pthread_sigmask`) or, since M17, a wake (`__ulock_wake`) that just made a peer runnable.
/// Written ONCE and called by record's mask and wake arms and replay's mirrors with the SAME
/// `(b, tid)`. That identity is what makes "both sides materialise the same signal" true by
/// construction instead of by two matches that could drift while both stayed green (symmetry
/// rule 1).
///
/// `Some((sig, handler))` is the only shape that produces a second landmark. `None` covers BOTH
/// "nothing was pending" and "the signal was discarded", which are indistinguishable to the trace
/// precisely because neither writes an event — and discarding is the kernel's own behaviour for a
/// signal whose disposition is ignore: it never runs anything, and the pending bit is gone.
///
/// `ThreadTable::take_deliverable` CLEARS the bit it returns, so this must be called exactly ONCE
/// per unmask or wake on each side, and a signal can never be materialised twice.
fn take_pending_delivery(b: &mut Box_, tid: usize) -> Option<(u64, u64)> {
    let sig = b.threads_mut().take_deliverable(tid)?;
    match b.sigtable().action(sig).disp {
        retrace_box::Disposition::Handler(handler) => Some((sig, handler)),
        retrace_box::Disposition::Ign => None,
        retrace_box::Disposition::Dfl => match retrace_arch::default_action(sig) {
            retrace_arch::DefaultAction::Ignore => None,
            // UNMODELLED, and loud about it rather than silently dropped. A signal whose default
            // action is Terminate, pended while masked and then unblocked, must KILL the process
            // here — which means appending `Event::Signal` plus the final full-memory snapshot and
            // breaking the record loop, and the matching terminal mirror on the replay side, i.e.
            // the shape record's terminal raise arm already has. That is a real piece of work, not
            // a line, and no guest reaches it (nothing in dyld/libSystem startup raises a signal;
            // `abort()` unblocks SIGABRT before raising it). Dropping it silently would turn a
            // process death into a clean exit — the worst possible failure for a determinism
            // oracle, because the recording and the replay would agree with each other and both be
            // wrong. Both sides reach this panic at the same landmark.
            retrace_arch::DefaultAction::Terminate => retrace_arch::refuse!(Signals, "signal {sig} became deliverable at an unmask or a wake and its default action is \
                 Terminate: the process must die here, and the terminal path (Event::Signal + final \
                 snapshot + break, plus its replay mirror) is not modelled at either landmark. \
                 Implement it before a guest needs this; do not drop the signal."),
        },
    }
}

/// M49 §3f S2: the clock id a `host_get_clock_service` (206) request asks for, read from the guest's
/// own request before the forward (record) or the recorded reply (replay) overwrites the buffer.
/// None for every other id. Both Forward arms call this with the same `m`, before the reply lands.
fn clock_service_request(b: &Box_, m: &machmsg::Msg2) -> Result<Option<u32>, String> {
    if m.msgh_id != machmsg::HOST_GET_CLOCK_SERVICE { return Ok(None); }
    // M51 §3h: `mach2_unreachable` answered a request the program could not read before this runs.
    let buf = b.read_va_checked(m.data, m.send_size as usize)
        .ok_or("the request buffer is unreadable after mach2_unreachable passed it")?;
    machmsg::decode_clock_service_request(&buf).map(Some)
}

/// M49 §3f S2: after a 206's reply has landed in guest memory (forwarded on record, applied on
/// replay), teach the box the port it names for `clock_id`. A failed call names no port. Both
/// Forward arms call this with the same arguments, so both sides learn the same name (the name is
/// the host's, recorded in the reply and applied verbatim on replay).
fn learn_clock_service(b: &mut Box_, m: &machmsg::Msg2, clock_id: Option<u32>, ret: u64, err: bool) {
    let Some(id) = clock_id else { return };
    if ret != machmsg::MACH_MSG_SUCCESS || err { return; }
    // The reply landed in the buffer `mach2_unreachable` already passed (a forward that succeeded).
    let Some(reply) = b.read_va_checked(m.data, machmsg::CLOCK_SERVICE_REPLY_LEN) else { return };
    if let Some(port) = machmsg::decode_clock_service_reply(&reply) {
        b.learn_clock_port(port as u64, id);
    }
}

/// M49 Ruling T5-I2: refuse a `semaphore_destroy` (3419) that names the `cond_sem` of an admitted
/// `__semwait_signal`, read from the guest's own request before the forward (record) or before the
/// recorded reply lands (replay). Ok for every other id. Both Forward arms call this with the same
/// `m`; record panics on an Err and replay reports it as a divergence.
fn semaphore_destroy_guard(b: &Box_, m: &machmsg::Msg2) -> Result<(), String> {
    if m.msgh_id != machmsg::SEMAPHORE_DESTROY { return Ok(()); }
    let buf = b.read_va_checked(m.data, m.send_size as usize)
        .ok_or("the request buffer is unreadable after mach2_unreachable passed it")?;
    let port = machmsg::decode_semaphore_destroy(&buf)
        .map_err(|e| retrace_arch::in_context("semaphore_destroy (3419) decode", e))?;
    b.check_sleep_semaphore("semaphore_destroy (3419)", port)
}

/// M52 §3d: what a forwarded semaphore RPC asked, read from the guest's own request before the
/// forward (record) or before the recorded reply lands (replay).
enum SemRequest { Create(u32), Destroy(u32) }

fn semaphore_request(b: &Box_, m: &machmsg::Msg2) -> Result<Option<SemRequest>, String> {
    if m.msgh_id != machmsg::SEMAPHORE_CREATE && m.msgh_id != machmsg::SEMAPHORE_DESTROY { return Ok(None); }
    let buf = b.read_va_checked(m.data, m.send_size as usize)
        .ok_or("the request buffer is unreadable after mach2_unreachable passed it")?;
    if m.msgh_id == machmsg::SEMAPHORE_CREATE {
        return machmsg::decode_semaphore_create_request(&buf).map(|v| Some(SemRequest::Create(v)));
    }
    machmsg::decode_semaphore_destroy(&buf).map(|p| Some(SemRequest::Destroy(p)))
}

/// M52 §3d: after a 3418 or 3419 reply has landed (forwarded on record, applied on replay), teach the
/// box the count of the semaphore the create named, or end the one the destroy killed. A failed call
/// changes nothing. Both Forward arms call this with the same arguments, so both sides learn the
/// same name (the host's, recorded in the reply and applied verbatim on replay). `Err` is a refusal
/// by value (record: `wall_or_bug`; replay: a divergence).
fn learn_semaphore(b: &mut Box_, m: &machmsg::Msg2, req: Option<SemRequest>, ret: u64, err: bool) -> Result<(), String> {
    let Some(req) = req else { return Ok(()) };
    if ret != machmsg::MACH_MSG_SUCCESS || err { return Ok(()); }
    match req {
        SemRequest::Create(value) => {
            let Some(reply) = b.read_va_checked(m.data, machmsg::CLOCK_SERVICE_REPLY_LEN) else { return Ok(()) };
            if let Some(port) = machmsg::decode_semaphore_create_reply(&reply) { b.note_semaphore_created(port, value); }
            Ok(())
        }
        SemRequest::Destroy(port) => {
            let Some(reply) = b.read_va_checked(m.data, 36) else { return Ok(()) };
            if machmsg::semaphore_destroy_reply_succeeded(&reply) { b.note_semaphore_destroyed(port)?; }
            Ok(())
        }
    }
}

/// Flush retrace's own stdout and stderr (record only, before a child can write to them).
fn flush_console() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// Appends an outside wake (M66): see the record loop. With `trace_log` it is said as a trap is.
fn append_wake(w: &mut Writer, wake: OutsideWake, trace_log: bool) -> Result<(), String> {
    if trace_log {
        let at = match &wake.at { retrace_trace::WakeAt::Entry => "Entry".to_string(), retrace_trace::WakeAt::Idle { pass } => format!("Idle {pass}") };
        let fds: Vec<String> = wake.ready.iter().map(|r| match r {
            retrace_trace::WakeReady::Fd { fd, .. } => fd.to_string(),
            retrace_trace::WakeReady::Kqueue { kq, .. } => format!("kq{kq}"),
            retrace_trace::WakeReady::Poll { thread, .. } => format!("poll(thread {thread})"),
        }).collect();
        eprintln!("[wake] at={at} clock={} ready={}", wake.clock, fds.join(","));
    }
    w.append(&Event::OutsideWake(wake)).map_err(|e| format!("append outside wake: {e}"))
}

/// M51 §3h: the landmark of a call answered with an error before it did anything, as a pointer the
/// program could not pass natively is: `ret` (an errno with `err`, or a `kern_return_t` without), no
/// writes, and the program resumes past it. Never forwarded or serviced.
#[allow(clippy::too_many_arguments)]
fn append_refused(w: &mut Writer, b: &mut Box_, count: &mut usize, num: u64, args: [u64; 8], ret: u64, err: bool,
                  thread: u32) -> Result<(), String> {
    w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(), net: None })
        .map_err(|e| format!("append refused pointer: {e}"))?;
    *count += 1;
    b.set_x0_err_and_return(ret, err);
    Ok(())
}

/// M51 §3h: does the recording carry the answer `append_refused` writes: `want_ret`, `want_err`, no
/// writes? Replay's mirrors compare a refusal they recompute with this; anything else is a divergence.
fn refusal_recorded(ret: u64, err: bool, writes: &[Region], want_ret: u64, want_err: bool) -> bool {
    ret == want_ret && err == want_err && writes.is_empty()
}

/// M51 §3h: would the kernel's copyout of every region of an emulated call's reply succeed natively?
/// (`Box_::prepare_reply` for each; the pages that pass are made present.) Record and the replay mirror
/// call it with the same regions before the reply is applied.
fn reply_reachable(b: &mut Box_, writes: &[Region]) -> bool {
    writes.iter().all(|r| b.prepare_reply(r.ipa, r.bytes.len()))
}

/// M51 §3h (t0 M6, `mm2_kobj`; fix round 2, T7-I2/I3): the answer natively given to a `mach_msg2` whose
/// message buffer the program could not have passed, or None when the box may go on. Two answers, both a
/// `kern_return_t` in x0 with `err` false, both measured:
/// - the request at `m.data` (`send_size` bytes) is unreadable: `MACH_MSG2_BAD_BUFFER` (t0 `mm2_kobj`);
///   a forwarded id's header is judged the same way, since the kernel reads it natively;
/// - the request is fine but the reply does not fit: it is written to the same buffer, so
///   `max(send_size, reply_len)` bytes must be writable (`prepare_reply` knows the AP write bit), else
///   `MACH_RCV_INVALID_DATA` (the fix round measured it natively for a 3409 request ending at a page edge).
///
/// `rcv_size` is not consulted: a reply longer than it is MACH_RCV_TOO_LARGE natively, unmeasured. Record
/// and replay call this with the same `(m, route)` before the route's arm.
fn mach2_unreachable(b: &mut Box_, m: &machmsg::Msg2, route: &machmsg::Route) -> Option<u64> {
    use machmsg::Route::*;
    let reply_len = match route {
        ServiceVmMap => machmsg::encode_vm_map_reply(0, 0).len(),
        ServiceVmRemap => machmsg::encode_vm_remap_reply(0, 0, 0, 0).len(),
        ServiceVmCopy => machmsg::encode_mig_error(0, 0, 0).len(),
        ServiceVmRealloc => machmsg::encode_vm_realloc_reply(0, 0).len(),
        ServiceGetSpecialPort => machmsg::encode_get_special_port_reply(0, 0).len(),
        ServiceSetSpecialPort | ServicePortsRegister | StubMigReply(_) => machmsg::encode_mig_error(0, 0, 0).len(),
        ServiceClockGetTime => machmsg::encode_clock_get_time_reply(0, 0, 0).len(),
        ServiceReclaimAlloc | ServiceReclaimFlush | ServiceReclaimResize => machmsg::encode_reclaim_reply(0, 0, 0, 0).len(),
        Forward(_) => 0,
        RefuseMqSend | RefuseMqRecv | Unsupported(_) => return None,
    };
    if b.read_va_checked(m.data, m.send_size as usize).is_none() { return Some(machmsg::MACH_MSG2_BAD_BUFFER); }
    if reply_len != 0 && !b.prepare_reply(m.data, reply_len.max(m.send_size as usize)) {
        return Some(machmsg::MACH_RCV_INVALID_DATA);
    }
    None
}

/// M50 §3c (B1): a box refusal reaching the record loop. A wall, marked at its site (Task 4 marks
/// M2's wall rows), passes through so `?` ends the recording with it; any other text is a retrace
/// bug and panics, as every one of these sites did before M50.
/// M59: the reply to a deferred-reclamation request (4822 allocate, 4823 flush, 4826 resize), from
/// the request `buf` the arm read and the same `Box_` call on both sides: record appends it, replay
/// byte-compares it, so symmetry rule 1 holds by construction. `Err` is a wall (a short request, or a
/// ring xnu would kill the process over) or a bug (another msgh_id), told apart by `wall_or_bug`.
fn reclaim_reply(b: &mut Box_, m: &machmsg::Msg2, route: &machmsg::Route, buf: &[u8]) -> Result<Vec<u8>, String> {
    use machmsg::Route::*;
    let answer = match route {
        ServiceReclaimAlloc => {
            let (len, max_len) = machmsg::decode_reclaim_alloc(buf)?;
            b.guest_reclaim_allocate(len, max_len)
        }
        ServiceReclaimFlush => b.guest_reclaim_flush(machmsg::decode_reclaim_count(buf, 4823)?)?,
        ServiceReclaimResize => b.guest_reclaim_resize(machmsg::decode_reclaim_count(buf, 4826)?)?,
        other => return Err(format!("reclaim_reply called for {other:?}")),
    };
    Ok(match answer {
        Ok(a) => machmsg::encode_reclaim_reply(m.reply_port, m.msgh_id, a, retrace_box::RECLAIM_NO_DEADLINE),
        Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
    })
}

fn wall_or_bug(m: String) -> String {
    if Unsupported::from_marked(&m).is_some() { m } else { panic!("{m}") }
}

/// One raise to record, for `record_raise` (M55 §3f): `kill`, `__pthread_kill` and SIGPIPE share the handling
/// that follows `classify_raise`.
struct RecordRaise {
    num: u64,
    args: [u64; 8],
    /// The raising thread: the writer for SIGPIPE.
    thread: u32,
    sig: u64,
    target: usize,
    kind: retrace_box::RaiseKind,
    /// The delivered frame's `si_code`: `SI_USER` for a `kill`, 0 for the kernel's SIGPIPE.
    si_code: u64,
    /// The raising call's own return, which a handler's frame on the raising thread must show.
    ret: u64,
    err: bool,
    /// Whether this raise appends the call's `Syscall` landmark (`kill`, `__pthread_kill`) or the call's
    /// generic arm already did (SIGPIPE, after the write's).
    landmark: bool,
    /// The kernel raised it: a pended one is delivered with `si_code` 0.
    kernel: bool,
}

/// The post-classification handling of a raise, on record (M55 §3f): pend, ignore, terminate, deliver or
/// interrupt, or refuse. `Some(outcome)` ends the recording (a terminal `Event::Signal` and the final
/// snapshot). Replay's mirror is `ReplaySession::mirror_raise`.
fn record_raise(w: &mut Writer, b: &mut Box_, count: &mut usize, r: &RecordRaise) -> Result<Option<Outcome>, String> {
    use retrace_box::RaiseKind as K;
    let RecordRaise { num, args, thread, sig, target, kind, si_code, ret, err, landmark, kernel } = *r;
    let landmark_event = |w: &mut Writer, b: &mut Box_, count: &mut usize, what: &str| -> Result<(), String> {
        if landmark {
            w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                .map_err(|e| format!("append {what}: {e}"))?;
            *count += 1;
        }
        Ok(())
    };
    match kind {
        // M55 §3h: before the append and before anything changes, so a replay never meets a landmark for it.
        K::Refuse => Err(wall(WallCategory::Signals, b.refuse_raise_text(target, sig))),
        K::Pend => {
            // M16: pended on the TARGET and materialised at its next unmask or wake, a syscall landmark.
            landmark_event(w, b, count, "pended raise")?;
            if kernel { b.threads_mut().pend_kernel(target, sig); } else { b.threads_mut().pend(target, sig); }
            if landmark { b.set_x0_err_and_return(0, false); }
            Ok(None)
        }
        // Ignored, or defaulting to ignore: one landmark, nothing delivered.
        K::Ignore => {
            landmark_event(w, b, count, "ignored raise")?;
            if landmark { b.set_x0_err_and_return(0, false); }
            Ok(None)
        }
        // M12: the ordinary Syscall event first, so the oracle still checks (num, args); the delivery is a
        // second landmark. esr/far are 0: no hardware fault happened.
        K::Deliver | K::Interrupt => {
            let retrace_box::Disposition::Handler(handler) = b.sigtable().action(sig).disp else {
                unreachable!("classify_raise returned Deliver or Interrupt for a signal with no handler") };
            landmark_event(w, b, count, "caught raise")?;
            // The raising call's return, in the context the frame is built from: PSTATE comes from SPSR_EL1,
            // which `set_x0_err_and_return` never writes (spikes/sigraisex0.c). A kill succeeded (0); a
            // SIGPIPE's write returned EPIPE.
            b.complete_syscall_before_delivery(ret, err);
            // M53 §3f (C2): a sleeper, `sigsuspend`er, semaphore or `kevent` waiter is ended first.
            if kind == K::Interrupt { b.interrupt_for_signal(target); }
            let (writes, resume_pc) = b.deliver_signal_to(target, sig, si_code, 0, 0, 0);
            // M16: `thread` here is the TARGET, not the caller.
            w.append(&Event::SignalDelivery { sig, si_code, si_addr: 0, handler, resume_pc, writes, thread: target as u32 })
                .map_err(|e| format!("append signal delivery: {e}"))?;
            *count += 1;
            Ok(None)
        }
        // TERMINAL: the event, then the final full-memory snapshot. `thread` is the RAISING thread
        // (`Event::Signal`'s format doc), not `target`.
        K::Terminate => {
            let pc = b.position();
            let final_snap = b.snapshot();
            b.shared_end()?;
            w.append(&Event::Signal { sig, pc, thread }).map_err(|e| format!("append signal: {e}"))?;
            w.append(&final_snap).map_err(|e| format!("append final snapshot: {e}"))?;
            *count += 2;
            Ok(Some(Outcome::Signal { sig }))
        }
    }
}

/// M55 §3f: the SIGPIPE a write's `EPIPE` raises, on record. Called after the write's own landmark is
/// appended and its return applied, by the generic arm and the iovec arm. The target is
/// `process_signal_target` (SIGPIPE is process-directed, measured), and `Some` ends the recording.
#[allow(clippy::too_many_arguments)]
fn record_sigpipe(w: &mut Writer, b: &mut Box_, count: &mut usize, thread: u32, num: u64, args: [u64; 8], ret: u64, err: bool)
    -> Result<Option<Outcome>, String> {
    if !b.sigpipe_due(num, args, ret, err) { return Ok(None); }
    let sig = retrace_arch::SIGPIPE;
    let target = b.process_signal_target(sig);
    let kind = b.classify_raise(target, sig);
    record_raise(w, b, count, &RecordRaise { num, args, thread, sig, target, kind, si_code: 0, ret, err,
                                              landmark: false, kernel: true })
}

fn record_box(mut b: Box_, trace_path: &Path, sink: Option<Box<dyn OutputSink>>,
              children: Option<ChildRecording>) -> Result<RecordSummary, String> {
    // M57 §3e: the real host, never the startup gate's override, so a recording never carries a stand-in.
    let os = retrace_arch::host_os();
    let host = retrace_trace::Host { product: os.product, build: os.build, cache_uuid: b.cache_uuid() };
    let mut w = Writer::create_with_host(trace_path, &host).map_err(|e| format!("create trace: {e}"))?;
    let mut count = 0usize;
    // M54 C10: retrace's own 0/1/2, which the console slots map to, start without FD_CLOEXEC, as a process's
    // do natively, so `cloexec_on_host` reads only what the guest set. Before the opening snapshot; record only.
    for fd in 0..3 {
        // SAFETY: F_SETFD on a descriptor number writes only that descriptor's flag word.
        unsafe { libc::fcntl(fd, libc::F_SETFD, 0); }
    }
    w.append(&b.snapshot()).map_err(|e| format!("append snapshot: {e}"))?; count += 1;
    // M52 §3i: after the snapshot, so no timer register is in it. Record only.
    b.watch_for_stalls();
    if let Some(c) = children { b.set_child_recording(c); }
    // M63b: from here the program's instructions run; a failure before this line is one it never saw.
    retrace_arch::mark_guest_started();

    let mut console = Console { sink, ..Console::default() };
    // M50 §3c (C1): the record loop runs inside this catch. A wall ends it either as a marked `Err`
    // (a record arm, a box method) or as a marked panic (a `refuse!` in code record and replay share),
    // and both become `Outcome::Refused` here, so the guest's output so far travels in the summary and
    // the trace keeps every landmark before the wall. Anything unmarked is no wall: an `Err` is trace
    // I/O, which returns as before, and a panic is a retrace bug, which resumes unwinding to the CLI's
    // hook and exit 70. The body keeps its pre-M50 indentation so the diff is the boundary alone.
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Outcome, String> {
    let outcome;
    // Bring-up diagnostic (RETRACE_TRACE=1): log every trap the record loop dispatches, so a
    // forwarded syscall/mach-trap that misbehaves is identifiable from the last line printed.
    let trace_log = std::env::var_os("RETRACE_TRACE").is_some();
    let verbose = retrace_arch::verbose();
    // The guest's task-port NAME (the result of task_self_trap −28, still host-forwarded this
    // milestone): machmsg routing needs it to recognize task-destined kernel RPCs. Learned
    // identically on record (forwarded result) and replay (recorded result).
    let mut guest_task_port: Option<u64> = None;
    // The landmarks appended when the mapped files were last compared, and the thread that made the last stop.
    let (mut compared, mut last_thread) = (w.events(), 0u32);
    loop {
        // M62 (§12.6): the host time of the landmarks appended since the last run, advanced past before
        // the next `run()` settles the schedule; replay adds each recorded `clock` in `finish_event`.
        // Must run before EVERY `b.run()` on record: it is the only place the owed ticks are advanced.
        { let owed = b.take_clock_owed(); b.advance_clock(owed); }
        // Shared file mappings (shared.rs): once after each landmark, before the program runs on, what another process wrote
        // meanwhile is compared and recorded. The schedule is settled first (`run()` would do it on entry, and then has nothing
        // to do), so that a sleep or a wait for another program is over. Never after a stop that appended nothing (a page-in):
        // that is the middle of a window.
        if w.events() != compared {
            compared = w.events();
            if b.shares_files() {
                let settled = b.settle_schedule();
                // A wake the settle took goes in even where the settle then met a wall, so that replay reaches the same one.
                if let Some(wake) = b.take_outside_wake() { append_wake(&mut w, wake, trace_log)?; }
                settled.map_err(|u| u.marked())?;
                let (writes, replaced) = b.shared_outside()?;
                if !writes.is_empty() {
                    let write = OutsideWrite { after: compared, thread: last_thread, writes, replaced };
                    w.append(&Event::OutsideWrite(write)).map_err(|e| format!("append outside write: {e}"))?;
                }
            }
        }
        let stop = b.run();
        // M66 (D3): another program answered at the scheduling point `run()` settled on entry. The wake follows the landmark whose
        // settle it belongs to and comes before whatever this stop appends, which is where replay's `finish_event` reads it. It is
        // not a landmark: it does not count.
        if let Some(wake) = b.take_outside_wake() { append_wake(&mut w, wake, trace_log)?; }
        // M42 §3f: record never steps and never arms a debug register, so no debug exit reaches it
        // and the exclusive shadow can never be set here. A shadow would mean an exit path skipped
        // `note_exit`.
        assert!(b.dbg_excl().is_none(), "record set the exclusive shadow at pc {:#x}, at the exit {stop:?}: {:?}",
            b.pc(), b.dbg_excl());
        // M15: the thread that produced this stop, captured ONCE and used by every append arm
        // below. Read here rather than at each append because this is the only point guaranteed to
        // be the trapping thread: `run()` reschedules at ENTRY, and no handler between here and the
        // append moves `current` (block/exit_current change state only). One source of the value,
        // ~35 uses — a stale or defaulted tag is the failure mode this ordering removes.
        let thread = b.threads().current() as u32;
        last_thread = thread;
        if trace_log {
            if let Stop::Syscall { num, args } = &stop {
                eprintln!("[trap] num={} (0x{:x}) pc={:#x} args=[{:#x},{:#x},{:#x},{:#x},{:#x},{:#x},{:#x},{:#x}]",
                    *num as i64, num, b.position(), args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7]);
                // Echo dyld's fd-1/2 diagnostics so a fatal error message is visible. Names the
                // console the slot STANDS FOR beside the number the guest used (M37 fix wave,
                // final review M5): `[fd17 (console 1)]` for a write through a `dup2(1, 17)`
                // alias, `[fd1 (console 2)]` after `dup2(2, 1)` — what the mirror decided, not
                // just the alias.
                if b.is_console_write(*num, args[0]) {
                    // M51 §3h: trace-only, so the readable prefix: the arm below owns the refusal.
                    let bytes = b.read_va_prefix(args[1], args[2] as usize);
                    let console = b.fds().console_of(args[0]).expect("is_console_write implies a Console slot");
                    eprintln!("[fd{} (console {console})] {}", args[0], String::from_utf8_lossy(&bytes));
                }
                // M2-mach diagnostic: decode + hexdump mach_msg2 sends (golden capture for the codec).
                if *num == MACH_MSG2 {
                    let send_size = ((args[2] >> 32) as usize).min(256);
                    eprintln!("[mach_msg2] msgh_id={} dest={:#x} reply={:#x} options={:#x} bits={:#x} send_size={} rcv_size={}",
                        args[4] >> 32, args[3] & 0xffff_ffff, args[3] >> 32, args[1],
                        args[2] & 0xffff_ffff, args[2] >> 32, args[6] & 0xffff_ffff);
                    for (i, chunk) in b.read_va_prefix(args[0], send_size).chunks(16).enumerate() {
                        eprintln!("  send+{:03x}: {}", i * 16,
                            chunk.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "));
                    }
                }
            }
            if let Stop::Fault { pc, esr, far } = &stop {
                // The terminal trap. CLAUDE.md advertises this flag as logging every dispatched
                // trap, and a crash is the one an M7-style bring-up most needs to see.
                eprintln!("[fault] pc={:#x} esr={:#x} far={:#x} ec={:#x}",
                    *pc, *esr, *far, (*esr >> 26) & 0x3f);
            }
        }
        // A call that reads a mapped file sees the program's stores through its shared mappings (shared.rs; record only).
        if let Stop::Syscall { num, args } = &stop {
            // Before the call: what the program stored is in its files, for the call and for any other process to see.
            b.shared_before(*num, args);
            b.shared_conflict()?;
        }
        // M65 §3e: a blocking socket call that would wait for another thread of the program parks its thread: it
        // blocks, its pc is rewound onto the `svc`, and it is resumed on that `svc` with its own `x0`. Replay decides
        // the same from the model (see `ReplaySession::advance`). This check is ahead of the whole match, so before the iovec
        // arm, the generic arm and `would_block`.
        //
        // R-T6-parklandmark: the park IS a landmark, as the workq park is. It carries the guest's own `num` and
        // `args`, returns nothing, and is marked `NetNote::Parked`; a piece of a write the park moved belongs to
        // it (its host time is in `clock`). The re-issued call completes as a landmark of its own.
        //
        // M66: a call on another program's connection, or on a listener with no in-program connection pending, parks when the
        // host has nothing for it (`Park::Outside`, its landmark `OutsideParked { sent }`, `sent` being the bytes of a write
        // that went in a non-blocking piece first); replay reads that verdict from the recording.
        if let Stop::Syscall { num, args } = stop {
            let note = match b.park_socket_call(num, args, ParkVerdict::Decide).map_err(wall_or_bug)? {
                Park::No => None,
                Park::InProgram => Some(NetNote::Parked),
                Park::Outside { sent } => Some(NetNote::OutsideParked { sent }),
            };
            if let Some(note) = note {
                // M66: a `recv(MSG_WAITALL)` that took a piece before it parked carries the bytes as the landmark's writes, which replay
                // applies (every other park carries none).
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: b.take_park_writes(), thread, clock: b.take_host_clock(),
                                           net: Some(note) })
                    .map_err(|e| format!("append park: {e}"))?; count += 1;
                b.set_x0_err_and_return(args[0], false);
                continue;
            }
            // M66: a `recv(MSG_WAITALL)` on another program's connection that the park decision finished on the host (the whole length,
            // or what the call had at the end of the connection) is answered here, with the bytes of its last piece. Replay's generic
            // tail applies it (the decision is the recording's: no park landmark came before this one).
            if let Some((ret, err, writes)) = b.take_outside_read_answer() {
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append waitall read: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
                b.note_fd_effects(num, args, ret, 0, err, None).map_err(wall_or_bug)?;
                continue;
            }
        }
        match stop {
            Stop::Syscall { num, args } if num == SYS_EXIT => {
                let final_snap = b.snapshot();          // final-memory landmark
                // M17: the clean-exit path only — see `assert_no_stranded_signals`. The crash path
                // deliberately does not call this: a guest already dying must be diagnosed by its
                // crash, not by a secondary guard firing on top of it.
                b.assert_no_stranded_signals();
                b.shared_end()?;
                w.append(&Event::Exit { code: args[0], thread }).map_err(|e| format!("append exit: {e}"))?; count += 1;
                w.append(&final_snap).map_err(|e| format!("append final snapshot: {e}"))?; count += 1;
                outcome = Outcome::Exit { code: args[0] };
                break;
            }
            // M6: a stage-1 guest fault ends the recording as a CRASH — a successful recording
            // (mirror: replay's crash verify in advance()). Same terminal shape as exit:
            // Event::Crash, then the final full-memory snapshot.
            //
            // M12: unless the guest installed a handler for the signal that fault maps to, in which
            // case it is DELIVERED instead. The disposition check comes FIRST. Before M12 this arm
            // never consulted sigtable at all, so a guest that installed a SIGSEGV handler and then
            // faulted was recorded as a terminal crash with its handler silently skipped.
            //
            // Only Stop::Fault is touched. Demand paging arrives as Stop::Other, a stage-2 abort,
            // and `Box_::resolve_stage2` (M49 F1) settles it before any Stop::Fault exists: a
            // page-in or a commit re-runs the instruction, and only a touch both pagers declined is
            // converted (M49 F2) into the stage-1 fault this arm then sees. So this still cannot
            // steal a demand-paging case, for exactly the reason M6's arm couldn't.
            Stop::Fault { pc, esr, far } => {
                // M51 §3b: native's signal, si_code and si_addr for every class the box converts.
                let (sig, si_code, si_addr) = retrace_arch::siginfo_of(esr, pc, far);
                // M51 §3d (T3-b): the box answers the disposition AND whether the handler's frame can
                // be pushed; a frame it cannot push is the kill native makes, with the signal it
                // kills with (SIGILL, or the fault's own on the main thread's stack).
                let sig = match b.fault_action(thread as usize, sig) {
                    FaultAction::Deliver { handler } => {
                    if b.threads().is_blocked_for(thread as usize, sig) {
                        return Err(wall(WallCategory::Signals, format!("raising blocked signal {sig} \
                            synchronously is not modelled: a fault cannot be deferred, POSIX leaves it \
                            undefined, and Darwin force-delivers. No pending set is modelled.")));
                    }
                    // C9: `deliver_signal_to(thread, …)`, not the `deliver_signal(…)` shorthand it
                    // delegates to. Behaviourally identical — the shorthand IS
                    // `deliver_signal_to(current)` — but replay's mirror spells the thread out, and
                    // this branch works hard to keep the two sides grep-identical so a reader can
                    // see symmetry rule 1 holding rather than having to chase a delegation to
                    // confirm it.
                    let (writes, resume_pc) =
                        b.deliver_signal_to(thread as usize, sig, si_code, si_addr, esr, far);
                    // A hardware fault has no target port to resolve — it is always attributed to
                    // whichever thread's vCPU context trapped — so `current` is permanently correct
                    // on this path. Contrast the __pthread_kill delivery below, which resolves its
                    // target thread from the port the guest named (M16).
                    w.append(&Event::SignalDelivery { sig, si_code, si_addr, handler,
                                                      resume_pc, writes, thread })
                        .map_err(|e| format!("append signal delivery: {e}"))?; count += 1;
                    continue;
                    }
                    FaultAction::Crash { sig } => sig,
                };
                let final_snap = b.snapshot();
                let site = crash_site_of(&final_snap, pc, b.shared_region_end());
                b.shared_end()?;
                w.append(&Event::Crash { pc, esr, far, sig, thread }).map_err(|e| format!("append crash: {e}"))?; count += 1;
                w.append(&final_snap).map_err(|e| format!("append final snapshot: {e}"))?; count += 1;
                outcome = Outcome::Crash { pc, esr, far, sig, site };
                break;
            }
            // Console writes are mirrored + faked (NOT forwarded) so record doesn't emit to the
            // record process's real stdout AND double the mirror; replay reproduces from the mirror.
            // `is_console_write` covers write AND write_nocancel — the shared predicate is what
            // keeps this arm and replay's mirror from drifting (M9; see its doc comment).
            // M51 §3e: the bytes go to the console the slot names (Box_::console_write_stream), and
            // to the live sink as they land.
            Stop::Syscall { num, args } if b.is_console_write(num, args[0]) => {
                let stream = b.console_write_stream(num, args[0]).expect("is_console_write said it is one");
                // M51 §3h (C3): the buffer is checked as a forwarded write's would be, then read through
                // the checked accessor; either failing is native's EFAULT, and nothing is printed.
                // M51 §3h (M-3): every page of the span is made present first, as a path's are.
                let Some(bytes) = b.prepare_forward_pointers(num, &args).ok()
                    .and_then(|()| b.present_read_span(args[1], args[2] as usize).ok())
                    .and_then(|()| b.read_va_checked(args[1], args[2] as usize)) else {
                    append_refused(&mut w, &mut b, &mut count, num, args, retrace_arch::EFAULT, true, thread)?;
                    continue;
                };
                console.write(stream, &bytes);
                flush_console();
                let ret = args[2];
                // Standard output can itself be a mapped file: what the print wrote there is this call's own.
                let writes = b.shared_after(num, &args, ret, false);
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err: false, writes, thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append write: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, false);
            }
            // A guest close of its identity console slot (0/1/2 while still the console) has its
            // HOST half FAKED, never forwarded: those descriptors are retrace's own (see
            // `is_console_close`), so forwarding lets the guest close retrace's stdout out from
            // under it — after which the CLI prints the mirrored recording into a closed fd and the
            // run reports success having emitted nothing. Measured with jq, whose exit path does
            // exactly this. Reports success, which is what a real close(1) would do.
            //
            // The TABLE half is real (M37 fix round 1, review C1): the slot is retired through the
            // same `FdTable::close` the generic path uses, so a later write to 1 is EBADF — the
            // kernel's answer — rather than a mirrored success, and a later `dup2(1, n)` is EBADF
            // too. `FdTable::close` only drops the host mapping; retrace's own fd 1 stays open.
            //
            // No replay mirror ARM is needed (contrast the console write): this appends an ordinary
            // recorded syscall whose (ret=0, err=false, no writes) replay reproduces through the
            // generic arm, whose (num, args) the divergence oracle still checks — and whose slot the
            // generic arm's M10 close mirror retires unconditionally. That mirror is what makes the
            // retirement below load-bearing: until M37 this arm did NOT retire the slot while
            // replay's mirror did, an asymmetry nothing observed until `is_console_write` became
            // table-driven, whereupon a write after `close(1)` was mirrored on record and not on
            // replay — two stdouts, rc 0 on both, no divergence (closewrite_e2e is the control).
            Stop::Syscall { num, args } if b.is_console_close(num, args[0]) => {
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append close: {e}"))?; count += 1;
                b.fds_mut().close(args[0]);
                b.set_x0_err_and_return(0, false);
                // M48 K6: replay finishes this landmark through the generic mirror, which calls the
                // hook, and a close is in the hook's fd set, so record calls it too: the same method
                // with the same arguments on both sides (symmetry rule 1). The other hook-less arms
                // whose landmarks replay finishes there are outside the fd set, where the hook does
                // nothing by construction (Box_::note_fd_effects).
                b.note_fd_effects(num, args, 0, 0, false, None).map_err(wall_or_bug)?;
            }
            // mmap is special-cased: it creates guest memory the program then writes with plain
            // stores (no syscall), so it cannot go through forward_and_diff. guest_mmap maps a
            // deterministically-addressed tracked backing and returns its IPA. Anon vs
            // file-backed is split on the MAP_ANON flag bit (dyld maps the shared cache +
            // dylibs file-backed; SPTM forbids ever hv_vm_map'ing a file page, so file-backed
            // mmap is anon-staged: pread the file into anon pages and record the bytes as writes).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MMAP && args[3] & MAP_ANON != 0 => {
                // Minor (b): an anonymous PROT_EXEC (JIT) mmap would need exec promotion but
                // guest_mmap installs plain RW+non-exec data pages. JIT is out of M2 scope; warn
                // loudly rather than silently hand back a non-exec page the guest can't run.
                // M48 §3f exempts MAP_JIT: the box keeps such a range and stamps the running thread's
                // view over it, so it is executable whenever that thread is protected. Every other
                // anonymous exec map keeps this warning (§11a item 2).
                if args[2] & 0x4 != 0 && args[3] & retrace_arch::MAP_JIT == 0 && verbose {
                    eprintln!("[retrace warn] anon PROT_EXEC mmap (len {:#x}) not promoted to exec (JIT out of M2 scope)", args[1]);
                }
                // A MAP_FIXED address the guest's own space cannot hold is refused with an errno —
                // the kernel's answer — and recorded as an ordinary failed syscall. Replay
                // recomputes the same verdict from the same pure geometry check and byte-compares
                // (ret, err) against the recording, so the symmetry is structural.
                let (ret, err) = match b.guest_mmap(args[0], args[1], args[2], args[3]) {
                    Ok(ipa) => (ipa, false),
                    Err(errno) => (errno, true),
                };
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mmap: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MMAP => {
                // Same FIXED-address refusal as the anonymous path above; nothing was mapped, so
                // there is no region to promote and no staged bytes to record.
                b.shared_before_mmap(args);
                let (ret, err, writes) = match b.guest_mmap_file(args[0], args[1], args[2], args[3], args[4] as i32, args[5]) {
                    Ok((ipa, writes)) => {
                        // PROT_EXEC (0x4): promote the freshly-mapped region to RO+exec (ATTR_CODE)
                        // stage-1 pages so the guest can execute from it under W^X (e.g. dyld
                        // mapping the shared cache's __TEXT). Done BEFORE resuming the guest, on
                        // record AND replay.
                        if args[2] & 0x4 != 0 { b.set_region_exec(ipa, args[1]); }
                        (ipa, false, writes)
                    }
                    Err(errno) => (errno, true, vec![]),
                };
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mmap_file: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }
            // munmap/mprotect (debt #2): honor them for real — drop + hv_vm_unmap the backing on
            // munmap so a later mmap can reuse the address; best-effort hv_vm_protect on
            // mprotect. Neither writes guest memory itself (the guest's own subsequent stores
            // do), so they're recorded like mmap: ret=0, no writes, reproduced by re-execution.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MUNMAP => {
                b.guest_munmap(args[0], args[1]);
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append munmap: {e}"))?; count += 1;
                b.set_x0_err_and_return(0, false);
            }
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MPROTECT => {
                b.shared_before_mprotect(args[0], args[1], args[2]);
                b.guest_mprotect(args[0], args[1], args[2]);
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mprotect: {e}"))?; count += 1;
                b.set_x0_err_and_return(0, false);
            }
            // sysctl({CTL_KERN, KERN_USRSTACK64}): answer from the guest's OWN stack top (M8-stack).
            // Forwarding this returns RETRACE's host-process stack address — ASLR'd, different every
            // run — which the guest then uses as a guest address (libstd derives its guard page from
            // it). That is semantically wrong independent of determinism, exactly like M2-cpuid's
            // TPIDR_EL0. Every other mib keeps forwarding, unchanged. The answer is deterministic, so
            // this takes the STANDARD symmetric posture: replay recomputes these same bytes and
            // byte-compares them against the recording (symmetry rule 1).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SYSCTL
                && is_usrstack64_mib(&b, args) => {
                let writes = b.usrstack64_reply(args);
                // M51 §3h (t0 M6): the reply goes through oldp and oldlenp, so a pointer the program
                // could not write is native's EFAULT, with nothing written.
                if !reply_reachable(&mut b, &writes) {
                    append_refused(&mut w, &mut b, &mut count, num, args, retrace_arch::EFAULT, true, thread)?;
                    continue;
                }
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sysctl usrstack64: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            // getrlimit(RLIMIT_STACK): answer from the guest's own stack size. Forwarding returns
            // the HOST's limits (measured: 8176 KiB soft / 65520 KiB hard), and libstd subtracts
            // this from usrstack64 to locate its guard page — the two must describe the SAME stack
            // or the result is a wild address. The guest passes RLIMIT_STACK | _RLIMIT_POSIX_FLAG
            // (0x1003), so mask before comparing. Deterministic => STANDARD symmetric posture,
            // exactly like the usrstack64 arm above.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_GETRLIMIT
                && (args[0] & !retrace_arch::RLIMIT_POSIX_FLAG) == retrace_arch::RLIMIT_STACK => {
                let writes = b.rlimit_stack_reply(args);
                // M51 §3h (t0 M6): the rlimit struct is written through x1; native is EFAULT.
                if !reply_reachable(&mut b, &writes) {
                    append_refused(&mut w, &mut b, &mut count, num, args, retrace_arch::EFAULT, true, thread)?;
                    continue;
                }
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append getrlimit stack: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            // shared_region_check_np (#294): pin the cache slide to 0 by reporting the UNSLID base
            // (0x180000000) as the shared region's start — dyld then computes slide 0 and lays the
            // cache at exactly the VAs page_in_cache maps. Writes the base into the guest out-pointer
            // (arg0) and returns success; regenerated identically on replay via the generic apply.
            //
            // Reporting success tells dyld the cache is ALREADY mapped at this base, so dyld reads it
            // directly and never calls #536 — therefore the demand-pager must be installed HERE (not
            // deferred to #536, which never fires for a cache dyld already believes is present). Done
            // on record AND replay so both page identical bytes.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SHARED_REGION_CHECK_NP => {
                b.install_cache_pager();
                if b.is_mapped(args[0]) {
                    let writes = vec![Region { ipa: args[0], bytes: retrace_box::SHARED_REGION_START.to_le_bytes().to_vec() }];
                    w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append shared_region_check: {e}"))?; count += 1;
                    b.apply_and_return(0, false, &writes);
                } else {
                    // dyld's deliberate error path (e.g. `shared_region_check_np((void*)-1)` to
                    // return a failure code): the kernel's copyout to the bad pointer yields EFAULT.
                    // Reproduce it deterministically — carry set, x0 = EFAULT, no writes.
                    const EFAULT: u64 = 14;
                    w.append(&Event::Syscall { num, args, ret: EFAULT, ret1: 0, err: true, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append shared_region_check(bad ptr): {e}"))?; count += 1;
                    b.set_x0_err_and_return(EFAULT, true);
                }
            }
            // shared_region_map_and_slide_2_np (#536): the kernel cache-mapping syscall. We do NOT
            // map here — the cache is lazily demand-paged (page_in_cache) on stage-2 faults. Install
            // the pager and return success. Installed on BOTH record and replay so both page
            // identical bytes; no cache bytes are ever written to the trace.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SHARED_REGION_MAP_AND_SLIDE_2_NP => {
                b.install_cache_pager();
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append shared_region_map: {e}"))?; count += 1;
                b.set_x0_err_and_return(0, false);
            }
            // dyld's inline __mac_syscall sandbox check (x16 = MAC_SYSCALL_MAGIC): cannot be
            // forwarded (host faults) — synthesize the unsandboxed result deterministically:
            // success (x0=0) and the out buffer (x2) cleared to 0 (= "not in a sandbox"). Recorded
            // as a normal syscall event so replay reproduces it via the generic apply path.
            Stop::Syscall { num, args } if num == MAC_SYSCALL_MAGIC => {
                if verbose { eprintln!("[retrace warn] dyld __mac_syscall(Sandbox) synthesized as success/unsandboxed (not forwarded; host would fault)"); }
                // Clear the out-buffer (arg2) ONLY when it is a real mapped pointer — the on-disk
                // dyld passes a query buffer there, but the cache-resident dyld's check passes a null
                // arg2 (result is purely the x0 return). Writing 8 bytes to a null/unmapped arg2
                // would panic apply_and_return.
                let writes = if args[2] != 0 && b.is_mapped(args[2]) {
                    vec![Region { ipa: args[2], bytes: vec![0u8; 8] }]
                } else { vec![] };
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mac_syscall: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            // mach_vm_allocate / mach_vm_map: allocate anonymous GUEST memory (never forward). The
            // kernel writes the chosen address into *args[1]; we allocate a deterministic guest IPA
            // and store it there, returning KERN_SUCCESS.
            Stop::Syscall { num, args } if num == MACH_VM_ALLOCATE || num == MACH_VM_MAP => {
                let (addr_ptr, size, mask, flags, prot) = vm_map_args(num, &args);
                let exec = prot & PROT_EXEC != 0;
                if exec && verbose { eprintln!("[retrace warn] mach_vm exec mapping (prot={prot:#x}) promoted to RO+exec"); }
                // M51 §3h (t0 M5 machbad, Ruling T0-l): the trap copies `*addr` in, then the address out.
                // A pointer the program could not pass natively is KERN_MEMORY_ERROR (0xa), xnu's answer
                // when that copyin fails, and nothing is mapped. A reserved page reads as its zeros, the
                // hint 0 it always was; `prepare_reply` commits it for the copyout.
                let Some(hint) = b.read_va_checked(addr_ptr, 8).filter(|_| b.prepare_reply(addr_ptr, 8)) else {
                    append_refused(&mut w, &mut b, &mut count, num, args, machmsg::KERN_MEMORY_ERROR, false, thread)?;
                    continue;
                };
                let req = u64::from_le_bytes(hint.try_into().unwrap()); // hint (honored when free)
                // cur_protection == 0 => a PROT_NONE address-space reservation (bookkeeping only,
                // demand-committed page-by-page on first touch by commit_reserved_page); anything
                // else is an eagerly-backed map. Mirrors the MIG 4811 split below (guest_vm_reserve
                // vs guest_vm_map) so a reservation arriving via the trap route genuinely reserves
                // and is never eager-backed (fatal at 24 GiB). MACH_VM_ALLOCATE always carries RW.
                // Both honour `mask` (see guest_vm_map_masked); replay passes the same one.
                // M52 §3b: a FIXED request without OVERWRITE over occupied memory is the kernel's
                // `kern_return_t`, returned in x0 with nothing written (the address stays as it was).
                let placed = if prot == 0 {
                    b.guest_vm_reserve_masked(req, size, mask, flags)
                } else {
                    b.guest_vm_map_masked(req, size, mask, flags, exec)
                };
                let ipa = match placed {
                    Ok(ipa) => ipa,
                    Err(kr) => { append_refused(&mut w, &mut b, &mut count, num, args, kr, false, thread)?; continue; }
                };
                let writes = vec![Region { ipa: addr_ptr, bytes: ipa.to_le_bytes().to_vec() }];
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mach_vm_map: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            // mach_vm_deallocate: free guest memory (drop the backing + stage-2 unmap).
            Stop::Syscall { num, args } if num == MACH_VM_DEALLOCATE => {
                b.guest_munmap(args[1], args[2]);
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mach_vm_dealloc: {e}"))?; count += 1;
                b.set_x0_err_and_return(0, false);
            }
            // mach_vm_protect: M13 routes it into the box like mprotect(74), through the SAME
            // `guest_mprotect` so record and replay cannot drift. Only `prot == 0` changes anything
            // (see guest_mprotect); every other value keeps the pre-M13 no-op-success behavior, so
            // dyld's RW→RO fixup protects are unaffected — Task 2 measured hello_rust's 47 calls as
            // 0x1/0x3/0x13 and never 0. `set_maximum` (args[3]) is ignored: M13 models current
            // protection only. Writes nothing itself, so it records like mprotect.
            Stop::Syscall { num, args } if num == MACH_VM_PROTECT => {
                b.shared_before_mprotect(args[1], args[2], args[4]);
                b.guest_mprotect(args[1], args[2], args[4]);
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mach_vm_protect: {e}"))?; count += 1;
                b.set_x0_err_and_return(0, false);
            }
            // mach_msg2 (−47): MIG kernel RPCs. Address-space ops are serviced against GUEST
            // IPAs (forwarding them lets the host kernel mutate retrace's own address space —
            // the M2-mach wall); a decided read-only/create-once allowlist still forwards;
            // anything unrecognized fails loudly with its decoded name (spec §Mechanism).
            Stop::Syscall { num, args } if num == MACH_MSG2 => {
                let m = machmsg::Msg2::unpack(&args);
                if m.send_size as usize > machmsg::SEND_SIZE_MAX {
                    return Err(wall(WallCategory::MachMessages,
                        format!("mach_msg2 send_size {:#x} implausibly large", m.send_size)));
                }
                let route = machmsg::route(&m, guest_task_port);
                // M51 §3h (t0 M6): a message buffer the program could not have passed natively is
                // answered before any route reads or writes it; replay's mirror makes the same call.
                if let Some(answer) = mach2_unreachable(&mut b, &m, &route) {
                    append_refused(&mut w, &mut b, &mut count, num, args, answer, false, thread)?;
                    continue;
                }
                match route {
                    machmsg::Route::ServiceVmMap => {
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let req = machmsg::decode_vm_map(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_vm_map (4811) decode", e)))?;
                        // cur_protection == 0 => a PROT_NONE address-space reservation (no backing,
                        // e.g. libmalloc's 24 GiB nano pointer range); anything else is a real
                        // backed map. See guest_vm_reserve / guest_vm_map. Both honour `mask`.
                        let placed = if req.cur_protection == 0 {
                            b.guest_vm_reserve_masked(req.address, req.size, req.mask, req.flags as u64)
                        } else {
                            let exec = req.cur_protection as u64 & PROT_EXEC != 0;
                            b.guest_vm_map_masked(req.address, req.size, req.mask, req.flags as u64, exec)
                        };
                        // M52 §3b: the kernel's refusal is the 44-byte mig_reply_error (id 4911), the
                        // only write of the landmark; replay byte-compares the same encoding.
                        let reply = match placed {
                            Ok(ipa) => machmsg::encode_vm_map_reply(m.reply_port, ipa),
                            Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
                        };
                        let writes = vec![Region { ipa: m.data, bytes: reply }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 vm_map: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceVmCopy => {
                        // M52 §3b: mach_vm_copy is recomputed, never recorded: the copy runs in the
                        // box on both sides, and the 44-byte reply is the landmark's only write.
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let (src, size, dst) = machmsg::decode_vm_copy(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_vm_copy (4807) decode", e)))?;
                        let kr = b.guest_vm_copy(src, size, dst);
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 vm_copy: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceVmRealloc => {
                        // M57 t7: mach_vm_reallocate is recomputed, never recorded or forwarded.
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let q = machmsg::decode_vm_realloc(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_vm_reallocate (4829) decode", e)))?;
                        let bytes = match b.guest_vm_reallocate(q.src, q.src_size, q.dst, q.dst_size, q.mask, q.flags as u64) {
                            Ok(d) => machmsg::encode_vm_realloc_reply(m.reply_port, d),
                            Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
                        };
                        let writes = vec![Region { ipa: m.data, bytes }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 vm_reallocate: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceVmRemap => {
                        // M39 wall 1: mach_vm_remap (4813). libffi's Apple trampoline table
                        // aliases libffi-trampolines.dylib's freshly-loaded __TEXT into the region
                        // it vm_allocate'd, shared, FIXED|OVERWRITE (measured on every `import
                        // ctypes`). Serviced as a stage-1 alias — the vm_map posture: reply
                        // synthesised here, recomputed and byte-compared on replay. The
                        // protections are the kernel's measured answer, derived by the box from
                        // the source's attribute and band, never chosen (spec R7, t2's two lines).
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let req = machmsg::decode_vm_remap(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_vm_remap (4813) decode", e)))?;
                        if req.copy != 0 {
                            return Err(wall(WallCategory::Memory,
                                "mach_vm_remap: copy=TRUE is unmodelled"));
                        }
                        if req.flags as u64 & VM_FLAGS_ANYWHERE != 0 {
                            return Err(wall(WallCategory::Memory,
                                "mach_vm_remap: VM_FLAGS_ANYWHERE is unmodelled"));
                        }
                        if Some(req.src_task as u64) != guest_task_port {
                            return Err(wall(WallCategory::Memory, format!(
                                "mach_vm_remap: src_task {:#x} is not the guest's own task port", req.src_task)));
                        }
                        if !(req.target + req.size <= req.src || req.src + req.size <= req.target) {
                            return Err(wall(WallCategory::Memory, format!(
                                "mach_vm_remap: target {:#x}+{:#x} overlaps src {:#x} — unmodelled",
                                req.target, req.size, req.src)));
                        }
                        // Final-review I1: FIXED without OVERWRITE over occupied VA is KERN_NO_SPACE
                        // (measured natively), refused as 4811 is: the 44-byte mig_reply_error.
                        let reply = match b.guest_vm_remap_checked(req.target, req.size, req.src, req.flags as u64) {
                            Ok((target, cur, max)) => machmsg::encode_vm_remap_reply(m.reply_port, target, cur, max),
                            Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
                        };
                        let writes = vec![Region { ipa: m.data, bytes: reply }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 vm_remap: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceGetSpecialPort => {
                        // task_get_special_port(3409). Never forwarded, since that would hand over
                        // the host's real ports. Two ports are modeled:
                        // - TASK_BOOTSTRAP_PORT (4), from libxpc's initializer. It is answered with a
                        //   REAL kernel-valid send right minted in retrace's OWN IPC space
                        //   (M2-xpcport). The minted name is nondeterministic, so it is RECORDED here
                        //   and replay applies it verbatim (the task_self posture).
                        // - TASK_DEBUG_CONTROL_PORT (10), from libdispatch's
                        //   `_voucher_activity_debug_channel_init` (M46 t0 M3). It is answered with
                        //   MACH_PORT_NULL. retrace keeps no debug control port, because the 3410 arm
                        //   below drops the one libtrace sets. libdispatch connects its debug channel
                        //   only `if (dbgp)` (voucher.c:844), so the channel's EVFILT_MACHPORT
                        //   registration never happens (M46 Ruling T0-a). The reply is
                        //   deterministic, so replay recomputes and byte-compares it.
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let which = machmsg::decode_get_special_port(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("task_get_special_port (3409) decode", e)))?;
                        let name = match which {
                            machmsg::TASK_BOOTSTRAP_PORT => b.mint_bootstrap_port(),
                            machmsg::TASK_DEBUG_CONTROL_PORT => 0,
                            other => return Err(wall(WallCategory::MachMessages, format!(
                                "only TASK_BOOTSTRAP_PORT (4) and TASK_DEBUG_CONTROL_PORT (10) \
                                 are modeled; got which={other}"))),
                        };
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_get_special_port_reply(m.reply_port, name) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 get_special_port: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceSetSpecialPort => {
                        // task_set_special_port(3410): libsystem_trace's initializer sets its
                        // TASK_DEBUG_CONTROL_PORT. No out-params → reply a mig_reply_error KERN_SUCCESS
                        // (id 3510) — never forwarded (would set retrace's OWN debug-control port); the
                        // inbound COPY_SEND descriptor is ignored. Only which==10 modeled. The reply is
                        // DETERMINISTIC → STANDARD symmetric posture (replay recomputes + byte-compares).
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let which = machmsg::decode_set_special_port(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("task_set_special_port (3410) decode", e)))?;
                        if which != machmsg::TASK_DEBUG_CONTROL_PORT {
                            return Err(wall(WallCategory::MachMessages, format!(
                                "only TASK_DEBUG_CONTROL_PORT (10) is modeled; got which={which}")));
                        }
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_mig_error(m.msgh_id, m.reply_port, machmsg::KERN_SUCCESS) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 set_special_port: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServicePortsRegister => {
                        // M47 §3e: mach_ports_register (3403), libxpc's xpc_atfork_prepare in fork's
                        // prepare handlers. It sets the port array a CHILD would inherit; the fork is
                        // refused, so no child exists and the parent observes only the reply. A
                        // mig_reply_error KERN_SUCCESS, never forwarded (it would register retrace's
                        // own). Deterministic → the standard symmetric posture: replay recomputes and
                        // byte-compares (the 3410 shape).
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        machmsg::decode_ports_register(&buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_ports_register (3403) decode", e)))?;
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_mig_error(m.msgh_id, m.reply_port, machmsg::KERN_SUCCESS) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 ports_register: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::ServiceReclaimAlloc | machmsg::Route::ServiceReclaimFlush
                    | machmsg::Route::ServiceReclaimResize => {
                        // M59: the deferred-reclamation ring, box-answered (retrace-box reclaim.rs). The
                        // reply is recomputed and byte-compared on replay; a flush or resize's unmaps and
                        // index writes are the box's on both sides, below the trace.
                        let buf = b.read_guest(m.data, m.send_size as usize);
                        let bytes = reclaim_reply(&mut b, &m, &route, &buf)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context(&format!("reclaim ring ({})", m.msgh_id), e)))?;
                        let writes = vec![Region { ipa: m.data, bytes }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 reclaim: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::StubMigReply(retcode) => {
                        // Optional/no-op kernel routine (no out-params): reply with a mig_reply_error
                        // carrying `retcode` (chosen in route() — 4822 vm_reclaim => KERN_NOT_SUPPORTED
                        // so libmalloc takes its no-reclaim fallback; 8000 task_restartable => success).
                        // Retcode tolerance verified in the Task 7 walk.
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_mig_error(m.msgh_id, m.reply_port, retcode) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 stub: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::RefuseMqSend => {
                        // M23 t5. The guest is sending to a real message queue — an XPC daemon.
                        // The box hosts no receivers, so the destination genuinely does not exist
                        // and `MACH_SEND_INVALID_DEST` is the truthful answer, not a stub. NEVER
                        // forwarded: forwarding would hand a live system daemon the guest's reply
                        // port and drag its nondeterministic replies into the trace, which is the
                        // proxy posture the measurement (S6) says is not needed for 13 of 17.
                        //
                        // Writes NOTHING: the guest's receive buffer is left exactly as it was, so
                        // both the return and the (empty) write set are constants, which is what
                        // lets replay recompute and byte-compare them instead of trusting them.
                        // M50 §3b: a refusal the program survives, in the wall line's format.
                        // M60: printed only under RETRACE_VERBOSE. Nearly every program that sends
                        // one carries on (SQLite, os_log, libxpc's lookups), so on a plain run the
                        // line was noise in front of the program's own output; the trace keeps the
                        // landmark either way, and walls.md tells a reader where the line went.
                        if verbose {
                            say_err(&retrace_arch::refused_line(&format!("mach_msg2 message-queue send \
                                (msgh_id {:#x} dest {:#x} send_size {})", m.msgh_id, m.dest, m.send_size),
                                "MACH_SEND_INVALID_DEST"));
                        }
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_SEND_INVALID_DEST, ret1: 0,
                            err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 mq refusal: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_SEND_INVALID_DEST, false, &[]);
                    }
                    machmsg::Route::RefuseMqRecv => {
                        // M38. A receive on a message queue. No sender exists in the box, so
                        // nothing can ever arrive; the code is `MACH_RCV_REFUSAL`, chosen by
                        // measurement (its doc has the table — the options word's own timeout
                        // was the semantic default and lost on one binary).
                        // NEVER forwarded: a real receive would block retrace's own thread on a
                        // queue only a daemon could fill. Writes NOTHING — the receive buffer is
                        // untouched — so both the return and the empty write set are constants
                        // replay recomputes (the RefuseMqSend posture).
                        // M50 §3b: a refusal the program survives, in the wall line's format.
                        // M60: under RETRACE_VERBOSE only, as the send's above.
                        if verbose {
                            say_err(&retrace_arch::refused_line(&format!("mach_msg2 message-queue receive \
                                (rcv_name {:#x} rcv_size {} options {:#x})", m.rcv_name, m.rcv_size, m.options),
                                "MACH_RCV_INVALID_NAME"));
                        }
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_RCV_REFUSAL, ret1: 0,
                            err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 mq receive refusal: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_RCV_REFUSAL, false, &[]);
                    }
                    machmsg::Route::ServiceClockGetTime => {
                        // M49 §3f S2 (R7): clock_get_time (1000) on a SYSTEM_CLOCK port, answered
                        // from the guest clock and never forwarded (the host answers host uptime).
                        // Deterministic, so the standard symmetric posture (the 3410 shape): replay
                        // recomputes and byte-compares. A refusal panics before anything is appended.
                        machmsg::check_clock_get_time(&m).map_err(wall_or_bug)?;
                        let (sec, nsec) = b.guest_clock_get_time(m.dest as u64).map_err(wall_or_bug)?;
                        let writes = vec![Region { ipa: m.data,
                            bytes: machmsg::encode_clock_get_time_reply(m.reply_port, sec, nsec) }];
                        w.append(&Event::Syscall { num, args, ret: machmsg::MACH_MSG_SUCCESS, ret1: 0,
                            err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 clock_get_time: {e}"))?; count += 1;
                        b.apply_and_return(machmsg::MACH_MSG_SUCCESS, false, &writes);
                    }
                    machmsg::Route::Forward(name) => {
                        // Body-level guard. `route()` is handed only the packed register file — the
                        // message HEADER — so a check that depends on the request BODY runs here,
                        // from the SAME function the replay mirror calls with the SAME bytes
                        // (symmetry rule 1 by construction). A no-op for ids with nothing to check.
                        // Read the body ONLY for an id that has something to check: read_guest
                        // panics on a span that crosses a backing, and the other allowlisted ids
                        // never touched guest memory before this guard existed. Both arms gate on
                        // the same predicate, so they still read identically.
                        if machmsg::forward_body_is_checked(m.msgh_id) {
                            let buf = b.read_guest(m.data, m.send_size as usize);
                            machmsg::check_forward_body(m.msgh_id, &buf)
                                .map_err(|e| wall_or_bug(retrace_arch::in_context("mach_msg2 forward guard", e)))?;
                        }
                        semaphore_destroy_guard(&b, &m).map_err(wall_or_bug)?;
                        let clock_id = clock_service_request(&b, &m)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("host_get_clock_service (206) decode", e)))?;
                        if verbose { eprintln!("[retrace] forwarding mach_msg2 {name} (msgh_id {}) to host (decided allowlist)", m.msgh_id); }
                        let sem_req = semaphore_request(&b, &m)
                            .map_err(|e| wall_or_bug(retrace_arch::in_context("semaphore RPC (3418/3419) decode", e)))?;
                        let (ret, _ret1, err, writes) = b.forward_and_diff(num, args);
                        learn_clock_service(&mut b, &m, clock_id, ret, err);
                        learn_semaphore(&mut b, &m, sem_req, ret, err).map_err(wall_or_bug)?;
                        if trace_log {
                            eprintln!("[mach_msg2] host ret={ret:#x} err={err}");
                            for w_ in &writes {
                                let shown = &w_.bytes[..w_.bytes.len().min(256)];
                                for (i, chunk) in shown.chunks(16).enumerate() {
                                    eprintln!("  reply@{:#x}+{:03x}: {}", w_.ipa, i * 16,
                                        chunk.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "));
                                }
                            }
                        }
                        w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                            .map_err(|e| format!("append mach_msg2 fwd: {e}"))?; count += 1;
                        b.set_x0_err_and_return(ret, err);
                    }
                    machmsg::Route::Unsupported(why) => {
                        if trace_log { eprintln!("[regs]\n{}\n[bt]\n{}", b.dbg_regs(), b.dbg_backtrace(24)); }
                        // M50 §3c: a message retrace does not route is a wall in `mach-messages`.
                        return Err(wall(WallCategory::MachMessages, format!("mach_msg2 at pc {:#x}: {why}", b.position())));
                    }
                }
            }
            // M18 Stage 2b: the mach semaphore WAIT (see `Box_::guest_sem_wait`). EMULATED, never
            // forwarded — forwarding it blocks retrace's OWN process forever on a semaphore only
            // the guest's worker could signal, which is exactly what both Stage 2a measurement runs
            // did (zero bytes of guest stdout; the one run whose exit code was captured was killed
            // by the external alarm). Writes nothing to guest memory — it only moves thread-table
            // state — so the event carries no writes, the same posture as the ulock pair's arms
            // below. `err` is hardcoded `false` because `guest_sem_wait` has no failure path; the
            // replay mirror recomputes that same constant and compares it, which is what keeps the
            // hardcode honest rather than merely quiet.
            //
            // `set_x0_err_and_return` is called even though the thread has just blocked, and that
            // is the `SYS_ULOCK_WAIT` arm's shape exactly: x0 is being set for the return this
            // thread will eventually resume THROUGH, and the next entry to `Box_::run()` sees
            // `needs_reschedule()` and switches to the worker. The switch itself stays below the
            // trace (symmetry rule 2), so nothing about the schedule is recorded.
            //
            // **The ORDER of these two arms is load-bearing.** They sit BEFORE the generic
            // negative-trap arm, whose first statement is Task 2's family-wide
            // `is_mach_semaphore_trap` guard; placed after it they would be dead code that compiles,
            // passes clippy, and silently hit the guard instead. The guard itself stays exactly
            // where it is: the other five stubs of the verified `-39..=-33` family are still
            // unserviced and must keep reaching it.
            Stop::Syscall { num, args } if num == retrace_arch::MACH_SEMAPHORE_WAIT => {
                let rc = b.guest_sem_wait(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sem_wait: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M52 §3d: the mach semaphore TIMED wait (-38), box-answered like -36 and never
            // forwarded: it has no `arg_kinds` row, so this arm's place BEFORE the generic negative
            // arm is what keeps it from being a wall there (C1's backstop, `refusal_before_forward`).
            // `ret` 0, `err` false and no writes: the real answer (49) comes at the wake into a
            // context both sides rebuild. A refusal ends the recording at a wall before the append.
            Stop::Syscall { num, args } if num == retrace_arch::MACH_SEMAPHORE_TIMEDWAIT => {
                let rc = b.guest_sem_timedwait(args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sem_timedwait: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M52 §3e: `swtch_pri` (-59) and `thread_switch` (-61), box-answered like -38 and for its
            // reason: no `arg_kinds` row (C1), so this arm's place before the generic negative arm is
            // what keeps them from being a wall there. A yield records `ret` 0 and nothing else; the
            // switch is the settle's, below the trace. A refusal ends the recording before the append.
            Stop::Syscall { num, args } if num == retrace_arch::MACH_SWTCH_PRI || num == retrace_arch::MACH_THREAD_SWITCH => {
                let rc = b.guest_yield(num, args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append yield: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M59: `mach_vm_reclaim_update_kernel_accounting_trap` (-63), box-answered for the
            // deferred-reclamation ring (`retrace-box`'s reclaim.rs): 0 bytes, no deadline. No
            // `arg_kinds` row (C1), so this arm's place before the generic negative arm is what keeps
            // it from being a wall there. Its two out-parameters are the writes, recomputed and
            // compared on replay; `guest_reclaim_accounting` checks both pointers with `prepare_reply`.
            Stop::Syscall { num, args } if num == retrace_arch::MACH_VM_RECLAIM_ACCOUNTING => {
                let (rc, writes) = b.guest_reclaim_accounting(args[1], args[2]);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append reclaim accounting: {e}"))?; count += 1;
                b.apply_and_return(rc, false, &writes);
            }
            // M18 Stage 2b: the mach semaphore SIGNAL (see `Box_::guest_sem_signal`). Never
            // forwarded, for the wait arm's reason exactly.
            //
            // This landmark does NOT appear once per guest signal, and nothing here may assume it
            // does. §5 item 7 of
            // `docs/superpowers/specs/2026-08-23-retrace-m18-stage2b-wqthread-measurements.md`
            // measured `dispatch_semaphore_signal`'s FAST path as a bare `ldaddl` on the count word
            // at `sem+0x30`, inside libdispatch's own object, issuing no trap at all — only the slow
            // path (a waiter exists) falls through to the trap. So an EMPTY `woken` is an ordinary
            // outcome here, not a lost wake, and neither this arm nor its mirror may read it as one.
            Stop::Syscall { num, args } if num == retrace_arch::MACH_SEMAPHORE_SIGNAL => {
                let (rc, woken) = b.guest_sem_signal(args);
                // M50 (T0-d): checked before the append, so a walled recording never holds this landmark and replay ends at the lookup (C2).
                let deliverable: Vec<usize> = woken.iter().copied()
                    .filter(|&t| b.threads().peek_deliverable(t).is_some())
                    .collect();
                if !deliverable.is_empty() {
                    return Err(wall(WallCategory::Signals, format!(
                    "semaphore signal woke thread(s) {deliverable:?} carrying a pending deliverable \
                     signal. A handled signal interrupts a semaphore wait at the raise and a \
                     masked one does not count as deliverable, so only a signal unmasked while the \
                     thread was parked reaches this wake, and delivering it there is not \
                     modelled.")));
                }
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sem_signal: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // Mach traps arrive as `svc #0x80` with a NEGATIVE trap number in x16. They forward +
            // memory-diff exactly like a BSD syscall (a negative x16 is a valid mach-trap selector
            // to the kernel; the reply is either in x0 — captured as `ret` — or written into a
            // guest message buffer — captured as `writes`). Special cases that hand back fresh
            // kernel state the diff can't reproduce (ports mapped into the guest, allocations that
            // must land in guest IPA space) are added here as they are discovered.
            Stop::Syscall { num, args } if (num as i64) < 0 => {
                // M50 §3c (B3): a trap with no row, or a semaphore trap no arm above models, ends the
                // recording here as a wall. The M18 assert below and `forwarded_shape`'s panic stay as
                // backstops; past this check no guest can reach either.
                if let Some(u) = retrace_arch::refusal_before_forward(num) { return Err(u.marked()); }
                // M18 Stage 2b: no mach semaphore trap may reach here. Forwarding one is not
                // whole-process-fatal the way forwarding the workq pair is, but it is
                // whole-process-HANGING, which is just as fatal to a recording: both Stage 2a
                // measurement runs blocked here forever and produced zero bytes of guest stdout.
                //
                // Guarded by FAMILY (`-39..=-33`), not by the wait/signal pair alone — fix round 1,
                // finding 5. The other five stubs hang identically, and a hang is expensive to
                // diagnose precisely because it produces no output to diagnose it with.
                //
                // This guard's SHAPE is the one the workq pair uses on the generic BSD forward arm,
                // but deliberately not its LOCATION: that arm is BSD-only and a negative trap
                // number never reaches it (measurements doc §2, corrected in 60cea11). Negative
                // traps are caught here, so the guard belongs here — and it sits BEFORE the
                // forward, which is the whole point: after it, the process is already blocked and
                // there is nothing left to assert from.
                assert!(!retrace_arch::is_mach_semaphore_trap(num),
                    "mach semaphore trap {num:#x} ({}) reached the generic forward \
                     arm — it must be serviced by its dedicated arm above (Box_::guest_sem_wait / \
                     guest_sem_signal). Forwarding it blocks retrace's own process forever on a \
                     semaphore only the guest's worker could signal. args={args:#x?}",
                    num as i64);
                let (ret, _ret1, err, writes) = b.forward_and_diff(num, args);
                // Learn the guest's task-port name from task_self_trap (−28) so machmsg routing can
                // recognize task-destined kernel RPCs. Mirrored on replay from the recorded result.
                if num == MACH_TASK_SELF && !err { guest_task_port = Some(ret); }
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None }).map_err(|e| format!("append mach-trap: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }
            // ---- M11-signals ---------------------------------------------------------------
            // Placed ABOVE the generic forward arm on purpose: that ordering is what keeps
            // forward_and_diff — which issues a raw svc in RETRACE's process — from ever seeing a
            // signal syscall. Before M11, `__pthread_kill(self, SIGABRT)` killed the recorder,
            // `sigaction` installed a guest VA as the RECORDER's handler (measured: hello_rust's
            // SIGSEGV query read back retrace's own libstd handler), and `kill` reached any host
            // pid. All three are gone by construction here, not by guard.
            //
            // Serviced state calls. Never forwarded; each synthesizes its own writeback and appends
            // an ordinary Event::Syscall, so the divergence oracle still checks (num, args) and
            // RETRACE_TRACE=1 still shows the sequence. Replay mirrors these.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SIGACTION => {
                // M51 §3h (C3): this landmark finishes in replay's generic tail, which makes the
                // pre-forward check, so record makes it too; it is also native's EFAULT for a bad pointer.
                if let Err(e) = b.prepare_forward_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                let sig = args[0];
                let new = if args[1] != 0 {
                    Some(retrace_box::decode_act(&b.read_guest(args[1], 24)))
                } else { None };
                // M63 final C1: a SIGCHLD action that a live child makes unfaithful ends the recording here,
                // before the action is set and before any append, so replay has no landmark to mirror.
                if let Some(a) = &new {
                    if let Some(u) = b.sigchld_action_wall(sig, a) { return Err(u.marked()); }
                }
                let old = match new {
                    Some(a) => b.sigtable_mut().set_action(sig, a),
                    None => b.sigtable().action(sig),
                };
                // oldact is `struct sigaction` — 16 bytes, NOT the 24-byte input struct.
                let writes = if args[2] != 0 {
                    vec![Region { ipa: args[2], bytes: retrace_box::encode_oldact(old).to_vec() }]
                } else { vec![] };
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sigaction: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            Stop::Syscall { num, args }
                if num == retrace_arch::SYS_SIGPROCMASK || num == retrace_arch::SYS_PTHREAD_SIGMASK => {
                // (how, set*, oldset*). A NULL `set` is a pure query — read the mask, change nothing.
                // M16: the mask belongs to the CALLING thread, which is `thread` here.
                // M51 §3h (t0 M6): a `set` the program could not read is native's EFAULT, before the mask
                // changes. A bad `oldset` is swallowed natively: the new mask applies, nothing is written,
                // the call returns 0. Replay's mirror makes the same two checks.
                let old = if args[1] != 0 {
                    let Some(bytes) = b.read_va_checked(args[1], 4) else {
                        append_refused(&mut w, &mut b, &mut count, num, args, retrace_arch::EFAULT, true, thread)?;
                        continue;
                    };
                    let set = u32::from_le_bytes(bytes.try_into().unwrap());
                    b.threads_mut().set_mask_of(thread as usize, args[0], set)
                } else {
                    b.threads().mask_of(thread as usize)
                };
                let writes = if args[2] != 0 && b.prepare_reply(args[2], 4) {
                    vec![Region { ipa: args[2], bytes: old.to_le_bytes().to_vec() }]
                } else { vec![] };
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sigprocmask: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
                // M16 Task 9: THE ANCHOR, and the design's load-bearing choice. A signal raised
                // while this thread's mask blocked it is materialised HERE, at the unmask landmark
                // — never at the scheduler's switch point, which lives inside `Box_::run()`, below
                // the trace, where a `SignalDelivery` could not be emitted at all. That is exactly
                // the argument M15 used to DELETE `Event::Sched` rather than reserve it, and it is
                // why the arm appends TWO landmarks (this Syscall, then the delivery) instead of
                // teaching the scheduler to write events.
                //
                // The limit this accepts: a signal left pending on a thread that never touches its
                // mask again is delivered NEVER, where a real kernel would deliver it at the next
                // opportunity.
                //
                // The target is the CALLING thread — the one holding the vCPU — so
                // `deliver_signal_to`'s Runnable guard is satisfied by construction. Worth stating
                // because the OTHER materialisation shape someone will reach for (delivering a
                // PEER's pending signal when its mask is changed for it) has no such invariant and
                // would hit that guard's panic.
                if let Some((psig, handler)) = take_pending_delivery(&mut b, thread as usize) {
                    // The frame must record that this sigprocmask SUCCEEDED, and `apply_and_return`
                    // alone cannot say so: the frame's PSTATE comes from SPSR_EL1, which
                    // `set_x0_err_and_return` never writes (it writes reg::CPSR). Same call, same
                    // reason, as the caught-raise arm below — omit it and the handler returns
                    // through `sigreturn` into a stale carry, where libc's syscall stub reads the
                    // unmask as having failed.
                    b.complete_syscall_before_delivery(0, false);
                    let (dwrites, resume_pc) =
                        b.deliver_signal_to(thread as usize, psig, retrace_arch::SI_USER, 0, 0, 0);
                    // `thread` is both caller and receiver here, so the tag is unambiguous — but it
                    // is the RECEIVER that `Event::SignalDelivery.thread` promises, which is what
                    // `mirror_delivery` compares its recomputed target against.
                    w.append(&Event::SignalDelivery { sig: psig, si_code: retrace_arch::SI_USER,
                                                      si_addr: 0, handler, resume_pc,
                                                      writes: dwrites, thread })
                        .map_err(|e| format!("append pending delivery: {e}"))?; count += 1;
                }
            }
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SIGPENDING => {
                // M16 Task 9: the real pending set. This used to write a constant zero, justified
                // as "Always empty, and TRUE by construction: raising a blocked signal asserts
                // below, so no signal can ever be pending. These two decisions stand or fall
                // together." Task 7 removed that assert and gave the box a per-thread pending set,
                // so the second decision fell — and the comment, having named its own expiry
                // condition, is the reason this one did not quietly outlive it.
                //
                // The CALLING thread's set, like the mask. POSIX's sigpending is the union of the
                // thread's pending signals and the PROCESS's; retrace models no process-wide
                // pending set (nothing pends one — `kill` and the timer pend on the main thread, M53
                // §3f, where the per-thread set is that thread's), so the union is the
                // per-thread set and this is exact, not an approximation.
                // M51 §3h (t0 M6, Ruling T0-h): a bad out-set is swallowed natively (ret 0, nothing
                // written), so it is not the pre-forward check's EFAULT; `prepare_reply` decides the write.
                let writes = if args[0] != 0 && b.prepare_reply(args[0], 4) {
                    let pending = b.threads().pending_of(thread as usize);
                    vec![Region { ipa: args[0], bytes: pending.to_le_bytes().to_vec() }]
                } else { vec![] };
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sigpending: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SIGALTSTACK => {
                // Fast-follow: decode/encode moved to `retrace_box::decode_stack`/`encode_oldstack`
                // (one shared pair, like `decode_act`/`encode_oldact` for `sigaction`) — no
                // behaviour change, this arm wrote the identical bytes by hand before.
                // M51 §3h (C3): as the `sigaction` arm — a bad new or old pointer is native's EFAULT.
                if let Err(e) = b.prepare_forward_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                let new = if args[0] != 0 {
                    Some(retrace_box::decode_stack(&b.read_guest(args[0], 24)))
                } else { None };
                // M16: the alternate stack belongs to the CALLING thread.
                let on_alt = b.on_altstack_of(thread as usize);
                let old = match new {
                    Some(ss) => b.threads_mut().set_altstack_of(thread as usize, Some(ss)),
                    None => b.threads().altstack_of(thread as usize),
                };
                let writes = if args[1] != 0 {
                    vec![Region {
                        ipa: args[1],
                        bytes: retrace_box::encode_oldstack(retrace_box::oldstack_answer(old, on_alt)).to_vec(),
                    }]
                } else { vec![] };
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sigaltstack: {e}"))?; count += 1;
                b.apply_and_return(0, false, &writes);
            }

            // M51 §3g (C4, R11): signal 0 sends nothing. It asks whether the target exists and may be
            // signalled, so it is answered, not raised. `kill(pid, 0)` is forwarded whatever the pid:
            // the program's pid is retrace's (M11), the answer depends on the host's process table,
            // and that is what a forwarded return records. `__pthread_kill(port, 0)` names a guest
            // thread, which only the box knows, so the box answers (`Box_::thread_probe`). This arm
            // sits before the raise arm, which takes every other signal, and before the generic arm,
            // which refuses every signal syscall. Replay's kill mirror leaves signal 0 to its generic
            // dispatch, which applies the recorded answer.
            Stop::Syscall { num, args }
                if (num == retrace_arch::SYS_KILL || num == retrace_arch::SYS_PTHREAD_KILL) && args[1] == 0 => {
                let (ret, err, writes) = if num == retrace_arch::SYS_KILL {
                    let (ret, _, err, writes) = b.forward_and_diff(num, args);
                    (ret, err, writes)
                } else {
                    let (ret, err) = b.thread_probe(args[0] as u32);
                    (ret, err, vec![])
                };
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append signal 0: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }

            // M53 §3f (Ruling T5-badsig): a signal outside 0..=31 is EINVAL as natively, before the pid or the
            // target is looked at. One landmark, no delivery. Replay's mirror asks the same function.
            Stop::Syscall { num, args }
                if (num == retrace_arch::SYS_KILL || num == retrace_arch::SYS_PTHREAD_KILL) && Box_::invalid_signal(args[1]) => {
                w.append(&Event::Syscall { num, args, ret: retrace_arch::EINVAL, ret1: 0, err: true, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append bad signal: {e}"))?; count += 1;
                b.set_x0_err_and_return(retrace_arch::EINVAL, true);
            }

            // M63 t1 (spec §6c): `kill(pid, sig)` to a child of this program that has not been reaped is
            // forwarded and its return recorded, as signal 0 is. Replay's kill mirror leaves it to the generic
            // tail (the same `live_child`), which applies the recorded return: it signals nothing.
            // `kill(child, 0)` never gets here: the signal-0 arm above forwards it for any pid.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_KILL && b.live_child(args[0]) => {
                let (ret, _, err, writes) = b.forward_and_diff(num, args);
                if !err { b.note_child_kill(args[0], args[1]); }
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append kill of a child: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }

            // The raise path. `kill(pid, sig)` and `__pthread_kill(port, sig)` differ only in how
            // the target is validated; the disposition decision below is shared.
            Stop::Syscall { num, args }
                if num == retrace_arch::SYS_KILL || num == retrace_arch::SYS_PTHREAD_KILL => {
                if num == retrace_arch::SYS_KILL {
                    // A SAFETY boundary, not a fidelity one: forwarding this would signal a REAL
                    // host process. getpid is not intercepted, so the guest's pid IS retrace's --
                    // measured, not assumed (M11 Task 1 Step 0 answer 2).
                    let self_pid = std::process::id() as u64;
                    if args[0] != self_pid {
                        // M63: a child this program already waited for. Its pid may belong to another process
                        // by now, so signalling it is refused by value (spec §12.3).
                        if b.reaped_child(args[0]) {
                            return Err(wall(WallCategory::ProcessCreation, format!(
                                "kill to a reaped child (pid {}, syscall 37): the pid may belong to another process by now",
                                args[0] as u32 as i32)));
                        }
                        return Err(wall(WallCategory::Signals, format!("kill to a pid other than the guest's \
                            own ({} != {self_pid}) is not modelled: it is a pid that is not a child this program started, so there is no \
                            process the guest may signal, and forwarding would signal a REAL host process. \
                            Implement a guest pid namespace before a guest needs this.", args[0])));
                    }
                }
                // M16: __pthread_kill's thread-port operand IS validated now, by `thread_of_port`,
                // which reads each live thread's own kport out of its own pthread struct — main
                // included, with no special case. It is fail-loud (panics rather than defaulting
                // to the current thread) because defaulting to the current thread is the exact
                // latent bug M16 exists to close: it would silently run the target's handler on
                // whoever happened to call __pthread_kill. Before this task the operand went
                // unchecked because 328 fired in no gate guest (measured: zero across
                // hello_dyn/hello_rust/jq) and the guest had exactly one thread on one vCPU, so any
                // port it could name was that thread; SIGTHREAD (Task 5) is the first guest that
                // exercises this. The path is not confined to that fixture, either: libc's abort()
                // issues __pthread_kill(self_kport, SIGABRT), so thread_of_port now runs on the
                // abort path of EVERY guest — measured with RETRACE_TRACE=1 on `panicky`:
                // `[trap] num=328 (0x148) pc=0x1804b65e8 args=[0x103,0x6,0x0,0x0,0x0,0x1]`, where
                // 0x103 is main's own kport. That is why panic_e2e now covers the target==caller
                // resolution case on every run, and it means whoever next tunes thread_of_port's
                // matching rules has a blast radius of "every aborting guest", not just SIGTHREAD.
                //
                // M16: __pthread_kill names a TARGET THREAD; kill names the process. M53 §3f (Ruling
                // T0-H4, t0 M8 and its Correction): natively a process-directed signal reaches the first
                // live thread, main first, that does not mask it, whoever sends it, and pends on main
                // when every thread masks it. Until M53 retrace picked the caller, which is the same
                // thread for every single-threaded guest.
                let sig = args[1];
                let target = if num == retrace_arch::SYS_PTHREAD_KILL {
                    b.thread_of_port(args[0] as u32)
                } else {
                    b.process_signal_target(sig)
                };

                // M17, widened by M53 §3f: the decision is `classify_raise` — mask, then the target's
                // state, then its disposition — a `Box_` method precisely so replay's mirror and the
                // timer consult the identical predicate rather than a second copy of it.
                let kind = b.classify_raise(target, sig);
                // M55 §3h: a handler for a thread blocked where its interruption is not modelled ends the
                // recording at this raise's wall. The rest, per kind, is `record_raise`, which SIGPIPE shares.
                let raise = RecordRaise { num, args, thread, sig, target, kind, si_code: retrace_arch::SI_USER,
                                          ret: 0, err: false, landmark: true, kernel: false };
                if let Some(o) = record_raise(&mut w, &mut b, &mut count, &raise)? { outcome = o; break; }
            }

            // Unmodelled, and loud about it. Each of these would otherwise reach forward_and_diff
            // and execute against RETRACE's process — 520/521 are live recorder-killing hazards
            // today, which is why they are asserted even though modelling them is out of scope.
            // M12: sigreturn(184) — the handler returning. Serviced, never forwarded. Its register
            // restore is recomputed identically on both sides by Box_::sigreturn_restore, so the
            // event carries no writes; (num, args) is still oracle-checked.
            //
            // Deliberately NOT followed by set_x0_err_and_return: sigreturn returns no value, and
            // that call would overwrite the x0 and pc just restored from the frame.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SIGRETURN => {
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append sigreturn: {e}"))?; count += 1;
                if retrace_arch::is_sigreturn_altstack_flag(&args) { b.sigreturn_altstack_flag(); }
                else { b.sigreturn_restore(args[0], args[2]); }
            }
            Stop::Syscall { num, .. } if num == retrace_arch::SYS_SIGWAIT =>
                return Err(wall(WallCategory::Signals, format!("{} waits for a signal, and retrace cannot \
                    deliver one to a waiting program yet", retrace_arch::syscall_display(num)))),
            // M51 §3g (R10): abort_with_payload ends the process with SIGABRT (t0 M4: 134), and dyld
            // ends a launch that cannot load a dylib through it. Recorded as the terminal a raised
            // SIGABRT is: Event::Signal with the caller as `thread`, then the final snapshot.
            Stop::Syscall { num, .. } if num == retrace_arch::SYS_ABORT_WITH_PAYLOAD => {
                let pc = b.position();
                let final_snap = b.snapshot();
                b.shared_end()?;
                w.append(&Event::Signal { sig: retrace_arch::SIGABRT, pc, thread })
                    .map_err(|e| format!("append signal: {e}"))?; count += 1;
                w.append(&final_snap).map_err(|e| format!("append final snapshot: {e}"))?; count += 1;
                outcome = Outcome::Signal { sig: retrace_arch::SIGABRT };
                break;
            }
            // terminate_with_payload names a process by pid, like kill; to any other it would end a
            // real host process, and no measured program calls it on itself (t0 M4).
            Stop::Syscall { num, .. } if num == retrace_arch::SYS_TERMINATE_WITH_PAYLOAD =>
                return Err(wall(WallCategory::Signals, format!("{} ends a process by pid, which retrace does not \
                    record (forwarded, it could end a real host process)", retrace_arch::syscall_display(num)))),

            // M18 t5: bsdthread_register is EMULATED, never forwarded (see
            // Box_::guest_bsdthread_register for both reasons — the guest's registration is the
            // guest's, AND forwarding hands guest addresses to the host kernel as retrace's own
            // thread-start functions).
            //
            // `writes` is empty and that is deliberate: the call writes no guest memory, and its
            // return is a compile-time constant that the replay mirror recomputes identically.
            // The byte-compare there IS the oracle (symmetry rule 1).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_BSDTHREAD_REGISTER => {
                let rc = b.guest_bsdthread_register(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append bsdthread_register: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M18 Stage 2a: workq_open is EMULATED, never forwarded (see Box_::guest_workq_open).
            // Forwarding brings up a real kernel workqueue for retrace's own process, which with
            // the REQTHREADS below makes the host create a worker thread INSIDE the recorder —
            // measured in a crash report, M18 Task 6.
            //
            // `writes` is empty and that is deliberate: the call writes no guest memory, and its
            // return is a constant the replay mirror recomputes identically. The byte-compare
            // there IS the oracle (symmetry rule 1).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_WORKQ_OPEN => {
                let rc = b.guest_workq_open(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append workq_open: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M18 Stage 2a: workq_kernreturn is EMULATED, never forwarded — same reason. Note this
            // arm may PANIC by design: `try_workq_kernreturn` returns `Err` BY VALUE for every
            // operation word no run has measured and, since M46, for a THREAD_KEVENT_RETURN it
            // cannot model (the wrong thread, an unmeasured change, a knote-table state) and a
            // THREAD_RETURN from the bound manager. This arm panics with that text before
            // appending, so the recorder stops here naming the cause rather than handing the
            // syscall to the host kernel. M18's per-opcode asserts inside REQTHREADS and
            // THREAD_RETURN panic directly. (Stage 2b t2 removed the REQTHREADS panic this comment
            // used to name; that opcode now builds the worker.)
            Stop::Syscall { num, args } if num == retrace_arch::SYS_WORKQ_KERNRETURN => {
                // M46: the Result form both arms share; a refusal still stops the recorder here.
                let rc = b.try_workq_kernreturn(args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append workq_kernreturn: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M45: kevent_qos is EMULATED, never forwarded (see Box_::guest_kevent_qos). With
            // KEVENT_FLAG_WORKQ the host kernel would act on RETRACE's own workqueue kqueue, the
            // workq pair's class (M44 t0 M1). This arm may PANIC by design: every shape but the three
            // measured ones (M46) is refused by value, naming the field, before anything is appended.
            //
            // `writes` is empty and that is deliberate: the call's own out-parameters are untouched,
            // and its return is a constant the replay mirror recomputes identically. A poke may fill
            // the event manager's list, but that is a box write both sides recompute (M46 R3), not
            // one this call records.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_KEVENT_QOS => {
                let rc = b.guest_kevent_qos(args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append kevent_qos: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M48 §3c (K1): kevent on a guest kqueue is MODELLED, never forwarded (see
            // Box_::guest_kevent). Forwarded, it would act on a host kqueue holding none of the
            // guest's knotes, and a wait would block the recorder. This arm may PANIC by design:
            // every unmodelled shape is refused by value before anything is appended.
            //
            // `writes` is empty and that is deliberate (R3): the event list the call fills, now or
            // at a later wake, is box output the mirror recomputes from the same guest memory and
            // box state. The exit-time full-memory comparison still covers every byte of it.
            //
            // M66 (D5): a kqueue holding a knote on another program's connection or on a listener asks the host kqueue for that
            // knote's events (a zero-timeout drain), and the landmark carries what the call delivered in its note, which replay is
            // handed instead (`HostEvents::Recorded`). A kqueue with no such knote notes nothing, as before.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_KEVENT => {
                let (rc, err, note) = b.guest_kevent(args, HostEvents::Look).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(),
                                           net: note.map(|events| NetNote::Kevents { events }) })
                    .map_err(|e| format!("append kevent: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, err);
            }
            // M53 §3f: setitimer and getitimer are EMULATED on the synthetic clock, never forwarded (see
            // Box_::guest_setitimer): forwarded, setitimer would arm the RECORDER's own timer. The old
            // or current value is written by the box, recomputed by the mirror from the same guest
            // memory and box state, so `writes` is empty and that is deliberate (R3).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_SETITIMER || num == retrace_arch::SYS_GETITIMER => {
                let (rc, err) = if num == retrace_arch::SYS_SETITIMER { b.guest_setitimer(args) } else { b.guest_getitimer(args) }
                    .map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append itimer: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, err);
            }
            // M53 §3f: sigsuspend (and pause, which is libc's sigsuspend of the current mask) installs the
            // call's mask, then either returns at once -- a pending signal the new mask lets through runs
            // its handler first, as the sigprocmask unmask does, and the call returns EINTR -- or blocks
            // as BlockReason::SigSuspend. The wake is the raise path's `Interrupt`, which writes EINTR into
            // the blocked context and builds the handler's frame with the PRE-call mask.
            Stop::Syscall { num, args }
                if num == retrace_arch::SYS_SIGSUSPEND || num == retrace_arch::SYS_SIGSUSPEND_NOCANCEL => {
                b.guest_sigsuspend(args).map_err(wall_or_bug)?;
                if let Some((psig, handler)) = take_pending_delivery(&mut b, thread as usize) {
                    w.append(&Event::Syscall { num, args, ret: retrace_arch::EINTR, ret1: 0, err: true, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                        .map_err(|e| format!("append sigsuspend: {e}"))?; count += 1;
                    b.complete_syscall_before_delivery(retrace_arch::EINTR, true);
                    let (dwrites, resume_pc) =
                        b.deliver_signal_to(thread as usize, psig, retrace_arch::SI_USER, 0, 0, 0);
                    w.append(&Event::SignalDelivery { sig: psig, si_code: retrace_arch::SI_USER,
                                                      si_addr: 0, handler, resume_pc,
                                                      writes: dwrites, thread })
                        .map_err(|e| format!("append sigsuspend delivery: {e}"))?; count += 1;
                } else {
                    b.sigsuspend_block();
                    w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                        .map_err(|e| format!("append sigsuspend: {e}"))?; count += 1;
                    b.set_x0_err_and_return(0, false);
                }
            }
            // M53 §3e: poll, select and pselect are EMULATED over guest pipes, never forwarded (see
            // Box_::guest_poll). Forwarded, the host kernel would poll its own descriptors and a wait
            // would block the recorder. `writes` is empty and that is deliberate (R3): the pollfd array
            // or the sets, now or at a later wake, are box output the mirror recomputes from the same
            // guest memory and box state; the exit-time full-memory comparison still covers every byte.
            Stop::Syscall { num, args } if retrace_arch::is_poll_family(num) => {
                // M63 §6b: a set that holds an end of a pipe a child holds is forwarded as one host call, and its
                // answer recorded as writes; replay applies them. Any other set is M53's model, below.
                if let Some((rc, err, writes)) = b.forward_poll_external(num, &args).map_err(wall_or_bug)? {
                    w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                        .map_err(|e| format!("append poll: {e}"))?; count += 1;
                    b.set_x0_err_and_return(rc, err);
                    b.note_child_poll();
                } else {
                    // M66 (D5): a set with a descriptor only the host can answer (an outside end, a listener, a child's pipe end beside a
                    // socket) asks the host without waiting, and the landmark carries the answer in its note, which replay is handed instead.
                    let (rc, err, note) = b.guest_poll(num, args, HostRevents::Look).map_err(wall_or_bug)?;
                    w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(),
                                               net: note.map(|revents| NetNote::Polled { revents }) })
                        .map_err(|e| format!("append poll: {e}"))?; count += 1;
                    b.set_x0_err_and_return(rc, err);
                }
            }
            // M53 §3g: flock is forwarded with LOCK_NB added (Box_::forward_flock), so the recorder
            // never waits; a call that would wait is a wall. The landmark carries the GUEST's args
            // (C4), not the host's `op | LOCK_NB`, and replay's generic dispatch applies the answer.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_FLOCK => {
                if let Err(e) = b.prepare_forward_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                let (ret, err) = b.forward_flock(args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append flock: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
            }
            // M53 §3c: readv, writev, preadv and pwritev translate their iovecs (Box_::guest_iovec). The
            // host kernel would take each iov_base as a host address: a forwarded writev answered
            // EFAULT and its bytes were lost, and readv was refused. A console writev is a console
            // write, printed here and forwarded nowhere, as the write arm above does; any other call
            // is forwarded once through a host iovec array and a reader's writes are each span's
            // changed bytes. This arm sits before the generic arm, whose assert makes that a checked fact.
            // Replay's mirror calls the same Box_::iovec_prepare with the same arguments.
            Stop::Syscall { num, args } if retrace_arch::is_iovec(num) => {
                b.would_block(num, args)?;
                // M65 5b: a reset end's write waits for the reset to land, a readv for what the model says it holds.
                // M65 10c: a wait the host never answers is the model disagreeing with the host, a bug (exit 70), never bad input.
                b.catch_up(num, args).map_err(wall_or_bug)?;
                // M66: a writev on another program's connection was tried on the host by the park decision above, which left its answer
                // (the whole write, or the host's error); a readv on one is forwarded without waiting, and parks if the host's
                // readiness went away since the look.
                let outside_nb = b.outside_forward_begin(num, args);
                // M65 5b: a writev on an in-program TCP end is answered by the model's room, never the host's.
                let (ret, err, mut writes, console_write) = if let Some((r, e)) = b.take_outside_answer() { (r, e, Vec::new(), None) } else {
                    match b.tcp_write_plan(num, args)? {
                        retrace_box::TcpWrite::Answer(r, e) => (r, e, Vec::new(), None),
                        retrace_box::TcpWrite::Clip(n) => b.guest_iovec(num, args, b.send_skip(), Some(n)).map_err(wall_or_bug)?,
                        retrace_box::TcpWrite::Plain => b.guest_iovec(num, args, b.send_skip(), None).map_err(wall_or_bug)?,
                    }
                };
                b.outside_forward_end(outside_nb, num, ret, err);
                if b.outside_reparks(num, args, ret, err).map_err(wall_or_bug)? {
                    w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(),
                                               net: Some(NetNote::OutsideParked { sent: 0 }) })
                        .map_err(|e| format!("append park: {e}"))?; count += 1;
                    b.set_x0_err_and_return(args[0], false);
                    continue;
                }
                // M65 10e: a readv or writev on a connection to a program outside this one waits on the host as the generic arm's
                // calls do: the stall watch restarts after it, or its wait would print a false "has run 20 s without blocking".
                writes.extend(b.shared_after(num, &args, ret, err));
                b.note_child_wait(num, &args);
                if let Some((stream, bytes)) = console_write { console.write(stream, &bytes); }
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append iovec: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
                b.note_fd_effects(num, args, ret, 0, err, None).map_err(wall_or_bug)?;
                if let Some(o) = record_sigpipe(&mut w, &mut b, &mut count, thread, num, args, ret, err)? { outcome = o; break; }
            }
            // M48 §3e: every SDK psynch number is EMULATED, never forwarded (see Box_::guest_psynch).
            // Forwarded, a psynch call acts on the HOST's psynch state keyed by retrace's own
            // addresses, blocking or waking the recorder. One arm serves them all: cvwait, cvsignal and
            // cvbroad are the port, and the box refuses every other number by value. This arm may
            // PANIC by design, with the refusal's text, before anything is appended (R5).
            //
            // `writes` is empty and `err` false, deliberately: the call writes no guest memory, the
            // mirror recomputes the caller's word identically, and a woken thread's word is written at
            // its wake into a context both sides rebuild (R3). A blocked cvwait returns 0 here and
            // gets its real answer at the wake (Global Constraints).
            Stop::Syscall { num, args } if retrace_arch::is_psynch(num) => {
                let rc = b.guest_psynch(num, args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append psynch: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M49 §3f S3 (R6): `__semwait_signal` (334) in libc `nanosleep`'s relative-timeout shape,
            // emulated and never forwarded. Forwarded, it sleeps the RECORDER for real on a host
            // semaphore while the guest clock stands still. The box admits the call or refuses it by
            // value (S4), then blocks the thread until its deadline on the guest clock; the idle
            // jump reaches it, and the wake writes ETIMEDOUT with the carry set. This arm may PANIC
            // by design, with the refusal's text, before anything is appended (R8).
            //
            // `ret` 0, `err` false and no writes, deliberately, as psynch's: the landmark is the
            // call, and its real answer comes at the wake into a context both sides rebuild.
            Stop::Syscall { num, args } if retrace_arch::is_semwait(num) => {
                let rc = b.guest_semwait_signal(num, args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append __semwait_signal: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M14 Task 7: bsdthread_create is EMULATED, never forwarded — the host would create a
            // real thread inside retrace's own process at a guest address (see
            // Box_::guest_bsdthread_create).
            //
            // M14 t11: it DOES now write guest memory — the child's kport into the guest's pthread
            // struct at +0xf8, the write `pthread_join` is unusable without — and the event STILL
            // carries no writes. That is deliberate, not an oversight. The value is
            // `guest_thread_kport(tid)`, a pure function of the guest's own syscall sequence,
            // and the replay arm below calls the same `guest_bsdthread_create` with identical args:
            // both sides therefore recompute the identical byte at the identical address (symmetry
            // rule 1), so recording it would be recording a constant. The exit-time full-memory
            // comparison still covers it, which is what keeps this honest rather than merely quiet.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_BSDTHREAD_CREATE => {
                let rc = b.guest_bsdthread_create(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append bsdthread_create: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M14 Task 8: a guest thread's exit (see Box_::guest_bsdthread_terminate). Never
            // forwarded — same reasoning as bsdthread_create above. `rc` is bound and recorded as
            // `ret` (fix round 1, I-2) even though it is always 0 today, exactly like
            // `bsdthread_create`'s neighbour arm below — the byte-compare on replay IS the
            // divergence oracle, and a hardcoded `ret: 0` would leave it permanently vacuous.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_BSDTHREAD_TERMINATE => {
                let rc = b.guest_bsdthread_terminate(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append bsdthread_terminate: {e}"))?; count += 1;
                // Task 8 fix round 1, M-4 panicked here because "no scheduler exists yet to switch
                // the vCPU away from it". M14 TASK 9 IS THAT SCHEDULER, so the panic is now
                // replaced by its intended behaviour — but note what is still ABSENT:
                // `set_x0_err_and_return` is deliberately NOT called. `guest_bsdthread_terminate`'s
                // doc is explicit ("Does not return"), and the real kernel never returns to a
                // thread that just terminated. The thread is now `Exited`, so the next entry to
                // `Box_::run()` sees `needs_reschedule()` and switches to a runnable thread instead
                // of resuming this one. The vCPU state left parked here is the exiting thread's and
                // is never resumed — `pick_next` skips `Exited` threads.
            }
            // M14 Task 8: the join blocking primitive (see Box_::guest_ulock_wait). Never
            // forwarded: syscall 515 is a real futex-shaped wait, and forwarding it would block
            // retrace's OWN process on a guest address — the same hazard class Task 1 measured
            // as fatal for bsdthread_create. Writes nothing to guest memory itself (the box only
            // READS the compared word), so the event carries no writes. An unmapped guest address
            // answers EFAULT — a legal guest behaviour — instead of panicking the box (fix round 1,
            // M-3).
            //
            // `err` is hardcoded `false`, and that is the FIX for round 1's I-2, not an oversight.
            // Both operation words `guest_ulock_wait` admits carry `ULF_NO_ERRNO` (bit 24), under
            // which the kernel reports failure as `-errno` in x0 with `PSTATE.C` CLEAR — measured
            // on this host, see that function's doc. The earlier `Result<u64, u64>` shape mapped
            // `Err(14)` to `set_x0_err_and_return(14, true)`, which set carry and sent the guest
            // into libsyscall's `cerror`; `__pthread_join`'s own `cmn w0, #0x4` then missed and it
            // re-waited forever. `guest_ulock_wait` now returns the raw signed x0 word, so there is
            // no `Err` variant left for this arm to turn into `err: true`.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_ULOCK_WAIT => {
                let rc = b.guest_ulock_wait(args);
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append ulock_wait: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
            }
            // M14 Task 9: the wake half of the pair 515 services (see Box_::guest_ulock_wake).
            // Task 8 left a fail-loud placeholder here because the exit-side wake address was
            // unmeasured; Task 9 measured it (task-9-measurements.md) and this is the real handler.
            // Still never forwarded, for Task 8's reason unchanged: forwarding would issue a real
            // __ulock_wake from retrace's OWN process against a guest address. Writes nothing to
            // guest memory (it only moves thread-table state), so the event carries no writes.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_ULOCK_WAKE => {
                let (rc, woken) = b.guest_ulock_wake(args);

                // M17: THE ANCHOR. A signal pended on a thread because it could not run is
                // materialised HERE, at the wake landmark that made it runnable — the same argument
                // the mask arm above makes for the unmask landmark, and for the same reason: the
                // scheduler's switch point lives inside `Box_::run()`, below the trace, where a
                // `SignalDelivery` could not be emitted at all.
                //
                // NO `complete_syscall_before_delivery` here, and that is the difference from the
                // other two materialisation sites. That call fixes SPSR_EL1 on the LIVE vCPU, which
                // is the CALLER — and here the caller is the WAKER, not the receiver. Calling it
                // here would corrupt the waker's PSTATE instead of the receiver's.
                //
                // But the receiver's OWN PSTATE still needs the equivalent fix, applied to its
                // SAVED context instead of the live vCPU: Task 1 measured its saved x0 as already 0
                // (`__ulock_wait`'s completed return value), and Task 4b measured its saved SPSR as
                // correspondingly UNPATCHED rather than "also completed" — C **set**
                // (`0x60000000`, `crates/retrace/tests/blockedctx.rs`), disagreeing with the
                // completed x0 sitting next to it. `complete_saved_syscall_before_delivery` is that
                // fix, targeted at `wtid`'s saved context rather than the live vCPU. Both halves are
                // load-bearing: the live version stays absent because the live vCPU is the waker;
                // the saved version is called because the receiver's own PSTATE needs the same
                // completed-syscall correction the kernel applies, just against different state.
                let deliver_to: Vec<usize> = woken.iter().copied()
                    .filter(|&t| b.threads().peek_deliverable(t).is_some())
                    .collect();
                // M50 (T0-d): checked before the append, so a walled recording never holds this landmark and replay ends at the lookup (C2).
                if deliver_to.len() > 1 {
                    return Err(wall(WallCategory::Signals, format!(
                        "one wake made {} threads deliverable at once ({deliver_to:?}); that needs N+1 \
                         landmarks at a single stop and a decision about their order, which is \
                         not modelled.",
                        deliver_to.len())));
                }
                // M50 (T0-d): likewise for a second deliverable signal on the one receiving thread.
                if let Some(&t) = deliver_to.first() {
                    if (b.threads().pending_of(t) & !b.threads().mask_of(t)).count_ones() > 1 {
                        return Err(wall(WallCategory::Signals, format!(
                            "woken thread {t} has more than one deliverable signal at this wake: at \
                             most one signal is delivered per wake, and queueing a second is not \
                             modelled.")));
                    }
                }
                w.append(&Event::Syscall { num, args, ret: rc, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append ulock_wake: {e}"))?; count += 1;
                b.set_x0_err_and_return(rc, false);
                if let Some(&wtid) = deliver_to.first() {
                    // M17 fix round 5: the sibling of the `deliver_to.len() <= 1` bound above, on
                    // the other axis, and it is there for the same reason. That one bounds how many
                    // THREADS one wake can make deliverable; this one bounds how many SIGNALS one
                    // woken thread can have. `take_pending_delivery` consumes exactly ONE bit, and
                    // the woken thread is Runnable by now — so `assert_no_stranded_signals`, which
                    // `continue`s on anything that is not `Blocked(_)`, would never see the
                    // leftover. A signal the guest was owed would simply vanish while record and
                    // replay agreed with each other: the one failure a determinism oracle cannot
                    // see, and the exact class that guard exists to catch.
                    //
                    // Deliberately OUTSIDE the `Some`/`None` match on the result, because the
                    // `None` case swallows just as silently: a disposition of `Ign` makes
                    // `take_pending_delivery` return `None` AFTER `take_deliverable` has already
                    // cleared the bit.
                    //
                    // Reachable in principle — two `pthread_kill`s at one blocked target — but no
                    // fixture in the tree produces it, so queueing at a wake is left unmodelled and
                    // LOUD rather than guessed.
                    let taken = take_pending_delivery(&mut b, wtid);
                    let second = b.threads().peek_deliverable(wtid);
                    // M50 (T0-d): the wall check above runs first; this assert is the bug backstop.
                    assert!(second.is_none(),
                        "woken thread {wtid} still has deliverable signal {second:?} after this \
                         wake materialised one: M17 materialises at most ONE signal per wake, so \
                         the second is silently swallowed — the thread is Runnable now, and \
                         assert_no_stranded_signals scans Blocked threads only. Queueing at a wake \
                         is deliberately unmodelled because no guest in the tree measures it; \
                         measure one before modelling it.");
                    if let Some((psig, handler)) = taken {
                        b.complete_saved_syscall_before_delivery(wtid, false); // always false: the receiver's own wait succeeded (its saved x0 is 0)
                        let (dwrites, resume_pc) =
                            b.deliver_signal_to(wtid, psig, retrace_arch::SI_USER, 0, 0, 0);
                        // The tag is the RECEIVER — the woken thread — not `thread`, which is the
                        // waker whose syscall this landmark belongs to. They always differ here, so
                        // this is the sharpest case of the rule `Event::SignalDelivery.thread`
                        // states, and `mirror_delivery`'s inline check is what enforces it.
                        w.append(&Event::SignalDelivery { sig: psig, si_code: retrace_arch::SI_USER,
                                                          si_addr: 0, handler, resume_pc,
                                                          writes: dwrites, thread: wtid as u32 })
                            .map_err(|e| format!("append woken delivery: {e}"))?; count += 1;
                    }
                }
            }

            // M63 t1: a posix_spawn that starts a CHILD. Read the descriptor's attrp and psa_flags through the
            // checked reader; an unreadable one falls through to the exec arm below (it answers EFAULT). The host
            // `posix_spawn` happens here and only here (`Box_::spawn_child`, record only); the landmark is an
            // ordinary `Event::Syscall` whose recorded pid write replay applies, with no mirror arm of its own:
            // replay's generic tail takes it (symmetry rule 2) and learns the child through `note_fd_effects`,
            // which this arm calls too. The generic arm's assert below stays: a forwarded spawn is never this.
            Stop::Syscall { num, args } if num == retrace_arch::SYS_POSIX_SPAWN
                && b.spawn_flags(args[2]).is_some_and(|f| !retrace_arch::spawn_is_setexec(f)) => {
                // The same pointer step the exec arm (and replay's generic tail, for every 244) makes.
                if let Err(e) = b.prepare_exec_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                // The CLI's sink writes and flushes each console write as it lands; flush again so the child's lines
                // follow the parent's in native order (spec §12.2).
                flush_console();
                b.shared_before_spawn()?;
                let out = b.spawn_child(&args).map_err(|u| u.marked())?;
                w.append(&Event::Syscall { num, args, ret: out.ret, ret1: 0, err: out.err, writes: out.writes, thread,
                                           clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append child spawn: {e}"))?; count += 1;
                b.set_x0_err_and_return(out.ret, out.err);
                b.note_fd_effects(num, args, out.ret, 0, out.err, None).map_err(wall_or_bug)?;
            }

            // M54 t3: exec in place, never forwarded (a forwarded exec would replace retrace's own process;
            // placed BEFORE the generic forward arm, which is the only guard). Everything that can refuse
            // happens before anything is appended: the pointer check, `read_exec_call`, `resolve`, the
            // argument vector, the pending-signal wall. A failed exec is an ordinary `Syscall` landmark
            // carrying the errno, which replay's generic tail applies; a wall ends the recording. Past
            // them the call is `Event::Exec` and `Box_::exec_image`, the same method replay calls with the
            // same input rebuilt from the event, so symmetry rule 1 holds by construction (spec 3c).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_EXECVE || num == retrace_arch::SYS_POSIX_SPAWN => {
                // M51 §3h (C3): the generic arm's pointer check plus every argv/envp page. Replay's generic
                // tail calls this same method for 59/244 (final review part 2, I1), so a failed exec leaves
                // the same backings on both sides; a successful one reaches the `Exec` mirror.
                if let Err(e) = b.prepare_exec_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                let call = match b.read_exec_call(num, args) {
                    Ok(c) => c,
                    Err(ExecRefusal::Errno(e)) => { append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?; continue; }
                    Err(ExecRefusal::Wall(m)) => return Err(m),
                };
                // M54 t4 (C1, Ruling T4-b): a SETEXEC spawn's actions come first, on a scratch table with their
                // host half done transactionally (`SpawnTxn`): the first failure is the call's errno and the
                // image is never looked at; a later failure rolls the host half back. Nothing persists.
                let mut txn = match call.spawn.as_ref().map(|p| b.spawn_actions_host(p)) {
                    None => None,
                    Some(Ok(t)) => Some(t),
                    Some(Err(SpawnFail::Errno(_, e))) => { append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?; continue; }
                    Some(Err(SpawnFail::Wall(m))) => return Err(m),
                };
                macro_rules! undo { () => { if let Some(t) = txn.take() { t.rollback(); } } }
                // The kernel finds and checks the file first and copies the argument strings in after.
                let resolved = match exec::resolve(&call, retrace_box::host_shared_region_end()) {
                    Ok(r) => r,
                    Err(ExecRefusal::Errno(e)) => { undo!(); append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?; continue; }
                    Err(ExecRefusal::Wall(m)) => { undo!(); return Err(m) }
                };
                match call.args_refusal.clone() {
                    Some(ExecRefusal::Errno(e)) => { undo!(); append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?; continue; }
                    Some(ExecRefusal::Wall(m)) => { undo!(); return Err(m) }
                    None => {}
                }
                // C5: a stop signal the new image would take is a wall, decided before anything is appended; the
                // terminating one is known now too, and ends the run after the `Exec` landmark (native ran the
                // exec and its new image died).
                let release = match b.exec_release_check(call.spawn.as_ref()) {
                    Ok(r) => r,
                    Err(m) => { undo!(); return Err(m) }
                };
                // The close set is the host kernel's answer, recorded (Ruling 3); a spawn's is over the post-action table.
                let closed = match &txn { Some(t) => t.closed.clone(), None => b.cloexec_on_host() };
                let mut img = exec::image(&call, &resolved.image, &resolved.script, &resolved.dylinker, &closed)
                    .unwrap_or_else(|m| panic!("exec: resolve accepted an image it cannot load: {m}"));
                if let Some(t) = &txn { img.host_new = t.host_new.clone(); }
                w.append(&Event::Exec { num, args, path: call.path.clone(), image: resolved.image, script: resolved.script,
                                        dylinker: resolved.dylinker, closed, thread })
                    .map_err(|e| format!("append exec: {e}"))?; count += 1;
                b.shared_exec();
                b.shared_conflict()?;
                b.exec_image(&img).map_err(|u| u.marked())?;
                if let Some(t) = txn.take() { t.commit(); }
                if let Some(sig) = b.take_exec_release().map_err(|u| u.marked())? {
                    assert_eq!(Some(sig), release, "exec: the release the check computed is the one taken");
                    // TERMINAL, as a raised fatal signal is: the event, the final snapshot, break. The pc is the
                    // new image's entry and the thread tag its only thread's.
                    let pc = b.position();
                    let final_snap = b.snapshot();
                    let nthread = b.threads().current() as u32;
                    b.shared_end()?;
                    w.append(&Event::Signal { sig, pc, thread: nthread })
                        .map_err(|e| format!("append signal: {e}"))?; count += 1;
                    w.append(&final_snap).map_err(|e| format!("append final snapshot: {e}"))?; count += 1;
                    outcome = Outcome::Signal { sig };
                    break;
                }
                assert_eq!(release, None, "exec: the release the check computed is the one taken");
                // The new image's `task_self_trap` teaches the name again.
                guest_task_port = None;
            }

            // M47 §3e: fork is refused, never forwarded — a forwarded fork would start a real child
            // of retrace. The exec arm's posture (M38): constant return, no writes; replay
            // recomputes and compares. EAGAIN is fork's documented process-limit failure (R2), and
            // libc's fork then runs its parent handlers and returns -1, a path it already has.
            Stop::Syscall { num, args } if retrace_arch::fork_refusal_errno(num).is_some() => {
                let e = retrace_arch::fork_refusal_errno(num).unwrap();
                // M63 F1: under `retrace test` (RETRACE_FORK_ENDS, set by the runner for its `record` child) a fork ends
                // the recording at a wall before any append, so the runner runs the binary natively. A program that
                // forks and expects the child (Rust's `Command` with a bare program name and a cleared environment
                // takes fork+exec) would otherwise see EAGAIN and fail where native passes. Plain `record` keeps
                // M47's refusal. Replay meets no landmark for it.
                if std::env::var_os("RETRACE_FORK_ENDS").is_some_and(|v| !v.is_empty()) {
                    return Err(wall(WallCategory::ProcessCreation,
                        format!("fork (syscall {num}): a child that is a copy of this program")));
                }
                // fork_refusal_errno is EAGAIN (35), fork's documented process-limit failure (M47 R2).
                // M63b: a child recorder (`record --child`, which sets RETRACE_CHILD_QUIET) keeps its own lines off the
                // child's stderr.
                if std::env::var_os("RETRACE_CHILD_QUIET").is_none() {
                    say_err(&retrace_arch::refused_line(&retrace_arch::syscall_display(num), "EAGAIN"));
                }
                w.append(&Event::Syscall { num, args, ret: e, ret1: 0, err: true, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append fork refusal: {e}"))?; count += 1;
                b.apply_and_return(e, true, &[]);
            }

            // M47 §3c: madvise is MODELLED, never forwarded (see Box_::guest_madvise). The zeros a
            // MADV_ZERO makes are applied here and recomputed by the mirror, never recorded (R3), so
            // the event carries no writes. A refusal panics before anything is appended (R5).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MADVISE => {
                let zeros = b.guest_madvise(args).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append madvise: {e}"))?; count += 1;
                b.apply_and_return(0, false, &zeros);
            }

            // M52 §3c: thread_selfid is MODELLED per guest thread, never forwarded: the host answers
            // the recorder's one thread id for every guest thread. The id is a pure function of the
            // thread table, so nothing is recorded but the return (the replay mirror recomputes it).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_THREAD_SELFID => {
                let id = b.guest_thread_selfid();
                w.append(&Event::Syscall { num, args, ret: id, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append thread_selfid: {e}"))?; count += 1;
                b.set_x0_err_and_return(id, false);
            }

            // M47 §3d: __mac_syscall is MODELLED per (policy, call), never forwarded: a policy may
            // write through a pointer INSIDE `arg` (AMFI's outFlags), which a forward hands the host
            // as a host address (NestedDest). This arm refuses an unmodelled pair by value
            // (`mac_syscall_model`); the generic arm's `writes_via_nested_pointer` assert is the
            // backstop if the arm is ever removed.
            // AMFI's answer is the host's, about retrace's own process (R4), asked with host-owned
            // pointers and recorded as the one 8-byte write at outFlags — the task_info posture. A
            // host error is recorded as that error with no write, which is what a native failure
            // looks like to dyld. Sandbox's call 2 keeps the errno the pre-M47 forward returned (R7);
            // its call 4 answers ENOTSUP with no write, as native and the forward both did (t0, H7).
            Stop::Syscall { num, args } if num == retrace_arch::SYS_MAC_SYSCALL => {
                let call = b.guest_mac_syscall(args).map_err(wall_or_bug)?;
                let (ret, err, writes) = match call {
                    retrace_box::MacSyscall::AmfiDyldPolicy { in_flags, out_ipa } =>
                        match retrace_box::host_amfi_dyld_policy(in_flags) {
                            Ok(flags) => (0, false, vec![Region { ipa: out_ipa, bytes: flags.to_le_bytes().to_vec() }]),
                            Err(errno) => (errno, true, vec![]),
                        },
                    retrace_box::MacSyscall::SandboxCheck { errno } => (errno, true, vec![]),
                    retrace_box::MacSyscall::SandboxContainerPath { errno } => (errno, true, vec![]),
                    // M64: Quarantine's label read and write on a descriptor, answered by the host.
                    c @ (retrace_box::MacSyscall::QuarantineGetinfoFd { .. }
                        | retrace_box::MacSyscall::QuarantineSetinfoFd { .. }
                        | retrace_box::MacSyscall::QuarantineAnswer { .. }) => b.host_quarantine(c),
                };
                w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes: writes.clone(), thread, clock: b.take_host_clock(), net: None })
                    .map_err(|e| format!("append __mac_syscall: {e}"))?; count += 1;
                b.apply_and_return(ret, err, &writes);
            }

            // Every other syscall goes through the general memory-diff engine (forwarded once).
            Stop::Syscall { num, args } => {
                // M11 correctness invariant: no signal syscall may reach forward_and_diff, which
                // issues a raw svc in retrace's own process. If one does, an arm above is missing.
                assert!(!retrace_arch::is_signal_syscall(num),
                    "signal syscall {num} reached the generic forward arm — it must be serviced or \
                     asserted above (M11 correctness invariant)");
                // M18 Stage 2a: the workqueue pair must never reach here. Forwarding them is not
                // merely wrong but whole-process fatal for the RECORDER: the host kernel brings up
                // a workqueue for retrace's own process and then creates a real worker thread in
                // it, entering `start_wqthread` -> `_pthread_wqthread`, which jumps through a
                // dispatch function pointer that is NULL in this process and dies at address 0.
                // Measured in a crash report, M18 Task 6 (stage2-measurements.md §3). The arms
                // above service both; this assert is what stops a later edit from removing one and
                // silently restoring the hazard — the same shape as the signal guard above.
                assert!(num != retrace_arch::SYS_WORKQ_OPEN && num != retrace_arch::SYS_WORKQ_KERNRETURN,
                    "workq syscall {num} reached the generic forward arm — it must be emulated \
                     above. Forwarding it creates a real host worker thread inside \
                     the recorder and takes a SIGSEGV at address 0.");
                // M45: kevent_qos joins them. With KEVENT_FLAG_WORKQ the host kernel resolves the
                // call to RETRACE's own workqueue kqueue (M44 t0 M1); the arm above emulates the one
                // measured shape and refuses the rest. This assert is what makes "never forwarded"
                // a checked fact rather than an arm-ordering accident (the gap M37 measured for
                // bsdthread_create).
                assert!(num != retrace_arch::SYS_KEVENT_QOS,
                    "kevent_qos (374) reached the generic forward arm — it must be emulated above \
                    . Forwarded, KEVENT_FLAG_WORKQ acts on retrace's own workqueue kqueue.");
                // M48 §3b: kevent (363) on a guest kqueue is emulated above. Forwarded, it acts on a
                // kqueue retrace never created, and a filter that blocks would block the RECORDER.
                // This assert makes "never forwarded" a checked fact (the bsdthread_create gap M37
                // measured).
                // M52 §3c: thread_selfid is answered per guest thread above. Forwarded, every thread
                // reads the recorder's one host id and main's 0 breaks recursive mutexes.
                assert!(num != retrace_arch::SYS_THREAD_SELFID,
                    "thread_selfid (372) reached the generic forward arm — it must be answered above.");
                assert!(num != retrace_arch::SYS_KEVENT,
                    "kevent (363) reached the generic forward arm — it must be emulated above.");
                assert!(!retrace_arch::is_poll_family(num),
                    "poll, select or pselect reached the generic forward arm — it must be emulated above.");
                assert!(num != retrace_arch::SYS_SETITIMER && num != retrace_arch::SYS_GETITIMER,
                    "setitimer or getitimer reached the generic forward arm — it must be emulated above; \
                     forwarded, it would arm the recorder's own timer.");
                // M53 §3c: the iovec calls are translated above. Forwarded as issued, the host kernel
                // reads each iov_base as a host address.
                assert!(!retrace_arch::is_iovec(num),
                    "iovec syscall {num} reached the generic forward arm — it must be translated above.");
                // M48 §3e: every psynch call is handled above, modelled or refused by value. Forwarded,
                // it acts on the HOST's psynch state keyed by retrace's own addresses, blocking or
                // waking the recorder.
                assert!(!retrace_arch::is_psynch(num),
                    "psynch syscall {num} reached the generic forward arm — it must be emulated above.");
                // M49 §3f: `__semwait_signal` and its `_nocancel` twin are handled above, modelled or
                // refused by value. Forwarded, the recorder itself would sleep on a host semaphore.
                assert!(num != retrace_arch::SYS___SEMWAIT_SIGNAL && num != retrace_arch::SYS___SEMWAIT_SIGNAL_NOCANCEL,
                    "__semwait_signal ({num}) reached the generic forward arm — it must be emulated above.");
                // M47 §3c: madvise joins them. Forwarded, the advice acts on RETRACE's backing of
                // the guest range: a MADV_FREE_REUSABLE there lets the host reclaim pages the guest
                // may later write through stage 2, and a MADV_ZERO wrote 512 KiB past the diff
                // window. The arm above models it; this assert makes "never forwarded" a checked
                // fact rather than an arm-ordering accident.
                assert!(num != retrace_arch::SYS_MADVISE,
                    "madvise (75) reached the generic forward arm — it must be modelled above. \
                     Forwarded, its advice acts on retrace's own backing of the guest range.");
                // M47 §3e: fork's row exists for the census and the views, which makes
                // `forwarded_shape` accept it; this assert is what keeps a missing refusal arm from
                // forwarding it and starting a real child of the recorder.
                assert!(retrace_arch::fork_refusal_errno(num).is_none(),
                    "fork ({num}) reached the generic forward arm — it must be refused above. \
                     Forwarded, it starts a real child of the recorder.");
                // M54: exec is never forwarded (it would replace retrace's own process). Every 59 and 244
                // lands in a returning arm above (the child wall, or the exec arm); this is the checked fact.
                assert!(num != retrace_arch::SYS_EXECVE && num != retrace_arch::SYS_POSIX_SPAWN,
                    "exec ({num}) reached the generic forward arm — it must be handled above. \
                     Forwarded, it would replace the recorder's own process image.");
                // M50 §3c (B3): an unrowed syscall, or one that writes through a nested pointer, ends
                // the recording here as a wall. It comes after the "never forwarded" asserts above,
                // which guard arms that must exist, and before the M27 assert below, which is now a
                // backstop, like `forwarded_shape`'s panic inside `forward_and_diff`.
                // M55 §3b, §3c: a datagram pair, and a call on a guest socket end the model cannot answer
                // (`shutdown` has no row), end the recording at a wall before anything is forwarded. Record-only,
                // and ahead of the generic refusal so the wall names the socket call.
                if let Some(m) = b.socket_refusal(num, args) { return Err(m); }
                // M55 §3g: a blocking call that would wait for another thread is a wall, before any forward.
                b.would_block(num, args)?;
                // M65 (T0-backlog): a connect to a listener of the program whose accept queue is full is a wall, on both sides.
                b.backlog_wall(num, args)?;
                if let Some(u) = retrace_arch::refusal_before_forward(num) { return Err(u.marked()); }
                // M52 §3c (T2-pidinfo): a thread looked up by id names an id the host never issued.
                if let Some(u) = retrace_arch::proc_info_refusal(num, &args) { return Err(u.marked()); }
                // M64: ffsctl admits only copyfile's measured command; any other is a wall before the forward.
                if let Some(u) = retrace_arch::ffsctl_refusal(num, &args) { return Err(u.marked()); }
                // M27: the destination sits behind a pointer INSIDE a guest struct, which
                // forward_and_diff never translates — so forwarding hands the host kernel a guest
                // IPA as a host address. No guest in the gate calls these (measured: absent from
                // M25's 69-number CPython census), so refuse rather than model it wrong.
                assert!(!retrace_arch::writes_via_nested_pointer(num),
                    "syscall {num} writes through a nested guest pointer (iovec.iov_base / \
                     msghdr.msg_iov) and retrace translates only top-level register operands, so \
                     forwarding it would hand the host kernel a guest address. Translating it needs \
                     the translate_mwl_regions treatment plus a measurement of the struct layout. \
                     Implement that before a guest needs this; do not forward it.");
                // M51 §3h (C3): a pointer the program could not pass natively returns EFAULT here,
                // never forwarded; a passing one has its pages made present first.
                if let Err(e) = b.prepare_forward_pointers(num, &args) {
                    append_refused(&mut w, &mut b, &mut count, num, args, e, true, thread)?;
                    continue;
                }
                // M65: before a read, the host must hold what the model says the read will see (record-only).
                // M65 10c: a wait the host never answers is the model disagreeing with the host, a bug (exit 70), never bad input.
                b.catch_up(num, args).map_err(wall_or_bug)?;
                // M65: an accept on a guest listener is answered from the connections record already holds, appended
                // here as the flock arm appends its own. Replay's generic tail finishes it (its `allocates_fd`
                // compare covers the new descriptor), with the note the landmark carries.
                if matches!(num, retrace_arch::SYS_ACCEPT | retrace_arch::SYS_ACCEPT_NOCANCEL) {
                    if let Some((ret, err, writes, note)) = b.accept_held(num, args).map_err(wall_or_bug)? {
                        w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes, thread, clock: b.take_host_clock(),
                                                   net: Some(note.clone()) })
                            .map_err(|e| format!("append accept: {e}"))?; count += 1;
                        b.set_x0_err_and_return(ret, err);
                        b.note_fd_effects(num, args, ret, 0, err, Some(&note)).map_err(wall_or_bug)?;
                        continue;
                    }
                }
                // M65 5b: a write on an in-program TCP end answers by the model's room (record-only; replay applies
                // the recorded answer). Appended as the accept arm appends its own.
                // M65 10c: its wait for room in the host's buffer is bounded the same way, and a miss is a bug.
                if let Some((ret, err)) = b.forward_tcp_write(num, args).map_err(wall_or_bug)? {
                    w.append(&Event::Syscall { num, args, ret, ret1: 0, err, writes: vec![], thread, clock: b.take_host_clock(), net: None })
                        .map_err(|e| format!("append tcp write: {e}"))?; count += 1;
                    b.set_x0_err_and_return(ret, err);
                    b.note_fd_effects(num, args, ret, 0, err, None).map_err(wall_or_bug)?;
                    if let Some(o) = record_sigpipe(&mut w, &mut b, &mut count, thread, num, args, ret, err)? { outcome = o; break; }
                    continue;
                }
                // M10: `ret` is already a GUEST descriptor when this syscall produced one, and a
                // successful close has already retired its slot — forward_and_diff owns both halves
                // of the fd contract so no caller has to remember the second one.
                // M63: before a forwarded wait for a child, so its lines and the parent's keep native order.
                if num == retrace_arch::SYS_WAIT4 || num == retrace_arch::SYS_WAIT4_NOCANCEL { flush_console(); }
                // M66: a call the guest made blocking, on another program's connection or listener, is forwarded without waiting on
                // the host. If the host changed its mind since the look (its connection reset before the `accept`), the thread
                // parks again, with a landmark of its own, instead of answering the guest an error it never had.
                let outside_nb = b.outside_forward_begin(num, args);
                let (ret, ret1, err, mut writes) = b.forward_and_diff(num, args);
                b.outside_forward_end(outside_nb, num, ret, err);
                if b.outside_reparks(num, args, ret, err).map_err(wall_or_bug)? {
                    w.append(&Event::Syscall { num, args, ret: 0, ret1: 0, err: false, writes: vec![], thread, clock: b.take_host_clock(),
                                               net: Some(NetNote::OutsideParked { sent: 0 }) })
                        .map_err(|e| format!("append park: {e}"))?; count += 1;
                    b.set_x0_err_and_return(args[0], false);
                    continue;
                }
                // A call that changed a mapped file: the new bytes are part of what it wrote into the program.
                writes.extend(b.shared_after(num, &args, ret, err));
                b.note_child_wait(num, &args);
                // M38: pipe's write end. Gated on the row, not on `ret1 != 0`, so the guest's x1
                // is touched for exactly the rows replay touches it for.
                if retrace_arch::returns_fd_pair(num) { b.set_ret1(ret1); }
                // M46 R7: gettimeofday's mach-time out-parameter is the guest's own clock, not the
                // host's (see Box_::synthesize_mach_time_out). The rewrite is appended to the
                // event's writes, so replay applies it last with no code of its own. A failed call
                // wrote nothing, so there is nothing to rewrite.
                if num == retrace_arch::SYS_GETTIMEOFDAY && args[2] != 0 && !err {
                    writes.push(b.synthesize_mach_time_out(args[2]));
                }
                // M65: what the host says about a socket call that replay cannot recompute (a listener's address, a
                // connect's verdict, an accept that reached the host).
                // M65 10c: its waits for a connect's verdict and for our connection to appear are bounded likewise; a
                // listener's full backlog is still the marked wall it was.
                let net = b.net_note(num, args, ret, err).map_err(wall_or_bug)?;
                w.append(&Event::Syscall { num, args, ret, ret1, err, writes, thread, clock: b.take_host_clock(), net: net.clone() }).map_err(|e| format!("append syscall: {e}"))?; count += 1;
                b.set_x0_err_and_return(ret, err);
                // M48 §3c: what the call did to the guest's kqueues and pipes (Box_::note_fd_effects),
                // after its return is set, as replay's generic mirror does. A refusal stops the
                // recorder after this landmark: the forward has already happened.
                b.note_fd_effects(num, args, ret, ret1, err, net.as_ref()).map_err(wall_or_bug)?;
                // M65: the host descriptors record holds for the model's pending ends follow the model (record-only).
                b.net_after(net.as_ref());
                if retrace_arch::is_close_syscall(num) || num == retrace_arch::SYS_DUP2 { b.reap_held(); }
                // M55 §3f: an EPIPE on a guest end raises SIGPIPE, after the write's own landmark.
                if let Some(o) = record_sigpipe(&mut w, &mut b, &mut count, thread, num, args, ret, err)? { outcome = o; break; }
            }
            // A stage-2 abort. `Box_::resolve_stage2` (M49 F1) is the one copy of the chain: the
            // cache pager and the reservation committer, regenerated identically here and on replay
            // so nothing about either page enters the trace, then (M49 F2) the conversion of an EL0
            // touch of unbacked memory into the stage-1 fault native takes. Anything else is a real
            // bring-up failure, and its text names the ESR class and the faulting address.
            Stop::Other { esr } => match b.resolve_stage2(esr) {
                Stage2::Resolved { committed } => {
                    // M13 t2: the retained PROT_NONE-reservation deviation is quantified rather
                    // than hand-waved (see the M13 spec). Record-only, like every other
                    // RETRACE_TRACE line.
                    if committed && trace_log { eprintln!("[commit] ipa={:#x}", b.fault_ipa()); }
                    continue;
                }
                // M49 F2: the guest is parked at its EL1 vector, and the next `run()` returns the
                // `Stop::Fault` the arm above records or delivers. Record-only line.
                Stage2::Converted { pc, esr, far } => {
                    if trace_log { eprintln!("[convert] pc={pc:#x} far={far:#x} esr={esr:#x}"); }
                    continue;
                }
                Stage2::Wall(u) => {
                    if trace_log { eprintln!("[regs]\n{}\n[bt]\n{}", b.dbg_regs(), b.dbg_backtrace(24)); }
                    return Err(u.marked());
                }
                // M50 §3c: an exception only retrace's own code takes is a bug, with the banner.
                Stage2::Bug(why) => {
                    if trace_log { eprintln!("[regs]\n{}\n[bt]\n{}", b.dbg_regs(), b.dbg_backtrace(24)); }
                    panic!("{why}");
                }
            },
            // Stop::Step is only produced by Box_::step(); record_box drives run(), never step().
            Stop::Unsupported(u) => return Err(u.marked()),
            Stop::Step => unreachable!("record_box drives run(), which never single-steps"),
        }
    }
    Ok(outcome)
    }));
    // However the run ended, what the program stored through a shared mapping is in its file natively.
    b.shared_flush();
    let ran = ran.map(|r| r.and_then(|outcome| b.shared_conflict().map(|()| outcome)));
    let outcome = match ran {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => match Unsupported::from_marked(&e) {
            Some(u) => Outcome::Refused(u),
            None => return Err(e),
        },
        Err(payload) => match Unsupported::from_panic(payload.as_ref()) {
            Some(u) => Outcome::Refused(u),
            None => std::panic::resume_unwind(payload),
        },
    };
    Ok(RecordSummary { stdout: console.stdout, stderr: console.stderr, outcome, events: count, fall_throughs: b.fall_throughs(),
                    children: b.recorded_children().to_vec(), unrecorded: b.unrecorded_children().to_vec() })
}

#[derive(Debug)]
pub struct ReplayReport { pub stdout: Vec<u8>, pub stderr: Vec<u8>, pub outcome: Outcome, pub fall_throughs: u64 }

/// M51 §3e: a replay's report, taking both captured streams. Every terminal arm builds its report
/// here, from the console and the box as disjoint fields, so no arm holds `self` while it does.
fn replay_report(console: &mut Console, b: &Box_, outcome: Outcome) -> ReplayReport {
    ReplayReport { stdout: std::mem::take(&mut console.stdout), stderr: std::mem::take(&mut console.stderr),
                   outcome, fall_throughs: b.fall_throughs() }
}
#[derive(Debug)]
pub struct Divergence { pub landmark: usize, pub pc: u64, pub detail: String }

/// M40: what one watch-aware single step did (`ReplaySession::step_watched`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stepped {
    /// One instruction retired.
    Retired,
    /// The next instruction writes an armed watch range. It has NOT retired: the watchpoint is
    /// pre-retire (spike F4c), so the guest is parked on the store.
    Watch,
    /// The next instruction is the window-ending trap. Nothing retired, and the trap is not
    /// consumed.
    AtTrap,
}

/// M41: what one fully armed single step did (`ReplaySession::step_armed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Armed {
    /// One instruction retired.
    Retired,
    /// The next instruction's address is an armed breakpoint. Nothing retired, and while it stays
    /// armed every further step stops here again.
    Break,
    /// The next instruction writes an armed watch range. Nothing retired (pre-retire, spike F4c).
    Watch,
    /// The next instruction is the window-ending trap. Nothing retired, and the trap is not
    /// consumed: `advance()` consumes it.
    AtTrap,
    /// The next instruction takes a real guest fault (a demand-paging one is handled and
    /// re-stepped instead). Nothing retired.
    Fault,
}

/// M40 §3e: a decoded recording — every whole, CRC-valid record, and whether `open_checked` dropped
/// a torn tail. Cheap to clone (the events are shared), so every session a debugger opens uses ONE
/// decode of the file. Before this, each session re-read and re-checked it (t0 M3: seconds of CPU
/// per session on a 97.6 MB trace, 64 % of it CRC).
///
/// M66 (D3): `events` holds no `Event::OutsideWake`; `load` splits them out into `wakes`, keyed by the number of other
/// events before each (see `split_host`), so a debugger position `(n, k)` never counts one.
#[derive(Clone)]
pub struct DecodedTrace { events: Rc<[Event]>, wakes: Rc<BTreeMap<usize, OutsideWake>>, outside: Rc<BTreeMap<usize, OutsideWrite>>, truncated: bool }

/// M57 §3e (R4): why `trace` cannot replay on this Mac, or None. Only a recording carrying a cache UUID is checked;
/// a static one, a torn header, another format and an unreadable file give None and are left to `DecodedTrace::load`.
pub fn host_refusal(trace: &Path) -> Option<String> {
    let host = retrace_trace::Reader::host(trace).ok().flatten()?;
    let recorded = host.cache_uuid?;
    let base = format!(
        "{} was recorded on macOS {} ({}) with a different shared cache; a recording replays only on the macOS build that made it",
        trace.display(), host.product, host.build);
    match retrace_box::host_cache_uuid() {
        Ok(live) if live == recorded => None,
        Ok(_) => Some(base),
        Err(e) => Some(format!("{base} (this Mac's shared cache could not be read: {e})")),
    }
}

/// Whether a park landmark's recorded `writes` fit the piece the call took (`sent` bytes). The one decision site for that check: replay's park
/// arm asks it, and no other code compares a park landmark's writes with its piece.
///
/// `window` is where the piece's own buffer lies, `[lo, hi)` (`Box_::park_piece_window`: from the piece's first byte to the end of the call's
/// buffer), and `None` for a park that has no buffer of its own, whose landmark carries no writes. A region that overlaps the window is the
/// buffer's: the recorder keeps the span one call changed from the window's start to its last changed byte rounded up to an 8-byte word
/// (`Box_::changed_span`), so it ends at most `sent` rounded up to 8 bytes from `lo` (and never past `hi`). A region that ends further on is
/// not a piece's capture. A region that lies wholly outside the window belongs to another argument of the call (`recvfrom`'s address length,
/// which the kernel writes in a window of its own), and replay applies it as it does any recorded write: it is not judged here.
fn park_writes_fit(writes: &[Region], window: Option<(u64, u64)>, sent: u64) -> bool {
    let Some((lo, hi)) = window else { return writes.is_empty() };
    let limit = lo.saturating_add(sent.next_multiple_of(8)).min(hi);
    writes.iter().all(|r| {
        let end = r.ipa.saturating_add(r.bytes.len() as u64);
        !(r.ipa < hi && end > lo) || end <= limit
    })
}

/// What `split_host` gives: the landmarks, the outside wakes and the outside writes.
pub type Split = (Vec<Event>, BTreeMap<usize, OutsideWake>, BTreeMap<usize, OutsideWrite>);

/// M66 (D3): take the events that are no landmarks (outside wakes, outside writes) out of a recording's events, so that
/// every position `(n, k)` keeps meaning what it did; each is keyed by the number of landmarks before it in the file, the
/// opening snapshot included, which is the `idx` a replay holds once it has consumed the landmark before it. Two of one
/// kind with one key are an error: record appends at most one per landmark.
pub fn split_host(events: Vec<Event>) -> Result<Split, String> {
    let mut kept = Vec::with_capacity(events.len());
    let (mut wakes, mut writes) = (BTreeMap::new(), BTreeMap::new());
    for e in events {
        let k = kept.len();
        match e {
            Event::OutsideWake(w) => if wakes.insert(k, w).is_some() { return Err(format!("two outside wakes before event {k}")); },
            Event::OutsideWrite(w) => if writes.insert(k, w).is_some() { return Err(format!("two outside writes before event {k}")); },
            e => kept.push(e),
        }
    }
    Ok((kept, wakes, writes))
}

impl DecodedTrace {
    pub fn load(trace_path: &Path) -> Result<Self, String> {
        // M57 §3e backstop: a foreign cache is refused before anything is decoded or restored.
        if let Some(why) = host_refusal(trace_path) { return Err(why); }
        let (events, truncated) = retrace_trace::Reader::open_checked(trace_path)
            .map_err(|e| format!("cannot open trace: {e}"))?;
        // M47: nothing kept because the header names ANOTHER format version means a different
        // retrace wrote the trace. Refuse it by name, not as `open_decoded`'s "empty/torn". A trace
        // that kept records never reaches this check.
        if events.is_empty() {
            if let Some(skew) = retrace_trace::Reader::format_skew(trace_path)
                .map_err(|e| format!("cannot open trace: {e}"))? { return Err(skew); }
        }
        let (events, wakes, outside) = split_host(events)?;
        Ok(DecodedTrace { events: events.into(), wakes: Rc::new(wakes), outside: Rc::new(outside), truncated })
    }
    /// The recording's landmarks, in order. Never an `Event::OutsideWake` or `OutsideWrite`: those are `wakes` and `outside_writes`.
    pub fn events(&self) -> &[Event] { &self.events }
    /// M66 (D3): the outside wakes, by the number of events (the opening snapshot included) before each, which is
    /// `ReplaySession::idx` once the landmark before it is consumed.
    pub fn wakes(&self) -> &BTreeMap<usize, OutsideWake> { &self.wakes }
    /// What another process changed in a mapped file, by the number of events before each, as `wakes` is keyed.
    pub fn outside_writes(&self) -> &BTreeMap<usize, OutsideWrite> { &self.outside }
    /// M50 §3c (R5): whether the recording has its end. See `trace_complete`.
    pub fn is_complete(&self) -> bool { trace_complete(&self.events) }
}

/// M54 §3i: one image's stretch of a recording. A recording is a sequence of epochs, one per image:
/// epoch 0's images come from the opening snapshot, and epoch k's from the k-th `Event::Exec`'s slices.
/// `first_event` is the index in the event list of the event that begins the epoch: 0 for the opening
/// snapshot, an `Exec`'s own index otherwise. A position `(n, k)` has consumed `n` events, so it is in
/// the last epoch whose `first_event < n`, and the exec's own stop `(first_event + 1, 0)` is the
/// first position of its epoch. `path` is what the program passed to the exec (a `#!` script's own
/// path, while `image` is the interpreter's slice), and `image` and `dylinker` are the arm64 slices.
/// Epoch 0 has an empty path and image: its bytes are in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Epoch { pub first_event: usize, pub path: Vec<u8>, pub image: Vec<u8>, pub dylinker: Vec<u8> }

/// The recording's epochs, in order: epoch 0, then one per `Event::Exec`.
pub fn exec_epochs(events: &[Event]) -> Vec<Epoch> {
    let mut v = vec![Epoch { first_event: 0, path: Vec::new(), image: Vec::new(), dylinker: Vec::new() }];
    for (i, e) in events.iter().enumerate() {
        if let Event::Exec { path, image, dylinker, .. } = e {
            v.push(Epoch { first_event: i, path: path.clone(), image: image.clone(), dylinker: dylinker.clone() });
        }
    }
    v
}

/// M50 §3c (R5, C2): whether a recording has its end, a terminal event (an exit, a crash or a fatal
/// signal). A recording that stopped at a wall, or whose recorder was killed, has none.
fn trace_complete(events: &[Event]) -> bool {
    events.iter().any(|e| matches!(e, Event::Exit { .. } | Event::Crash { .. } | Event::Signal { .. }))
}

/// A resumable replay engine. `open` restores the guest from a trace's leading snapshot; `advance`
/// consumes exactly one recorded landmark at a time — verifying each trap against the recording
/// (the divergence oracle) and applying the recorded kernel writes, NEVER executing a syscall.
/// `replay()` drives it to exit; the M3 reverse-debugger drives it to arbitrary landmarks. The
/// dispatch is identical whether it runs to the end or is stepped, so both share one engine.
pub struct ReplaySession {
    b: Box_,
    events: Rc<[Event]>,
    /// M66 (D3): the recording's outside wakes, by the number of events before each (`DecodedTrace::wakes`).
    wakes: Rc<BTreeMap<usize, OutsideWake>>,
    /// M66: the keys of the wakes `finish_event` has handed a settle, so a plain replay can tell at its end a wake it reached from one it
    /// never did (one after the last event, or between a landmark and the delivery recorded with it). Not part of a checkpoint: only
    /// `replay_opts` reads it, and it starts from the opening snapshot.
    wakes_offered: BTreeSet<usize>,
    /// The recording's outside writes, and the positions this session has applied one at.
    outside: Rc<BTreeMap<usize, OutsideWrite>>,
    outside_applied: BTreeSet<usize>,
    idx: usize,
    console: Console,
    // Mirror of record's task-port learning (see record_box): learned from the RECORDED
    // task_self_trap (−28) result so routing decides identically on replay.
    guest_task_port: Option<u64>,
    // open_checked dropped a torn/corrupt tail; surfaced only in the "expected recorded syscall"
    // diagnostic below. (Not one of the four state locals — a diagnostic carried alongside them.)
    truncated: bool,
}

// Manual Debug (the box is not Debug and dumping full guest memory would be useless): show only the
// position bookkeeping. Needed so `Result<ReplaySession, _>::unwrap_err` can format an unexpected Ok.
impl std::fmt::Debug for ReplaySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaySession")
            .field("idx", &self.idx)
            .field("events", &self.events.len())
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

/// The outcome of one `advance`: exactly one trace event was consumed (`Event`); the guest reached
/// a terminal outcome — a normal `exit` OR a crash — carrying the `ReplayReport` whose `outcome`
/// field discriminates which (`Exited`, run done); or a hardware breakpoint fired mid-window
/// (`Break`, M3 debugger only — carries nothing: the caller reads `landmark()`/`pc()`). `Break` is
/// unreachable under the plain `replay()` oracle, which never arms breakpoints.
/// M15 Task 5: both watch variants name the thread whose store triggered them. `Watch` was a unit
/// variant until now; a watch hit that cannot say WHO wrote is half an answer once a guest has more
/// than one thread. The two are populated at two independent sites — `Watch` in the `Stop::Other`
/// watchpoint arm, `WatchSyscall` in `finish_event` — both reading the live thread table, never a
/// cached copy, so the id is the scheduler's own answer at the instant of the hit.
pub enum Advance {
    Event,
    Exited(ReplayReport),
    Break,
    Watch { thread: u32 },
    WatchSyscall { watched: u64, thread: u32 },
}

impl ReplaySession {
    /// M50 §3c (C2): what replay makes of a stop it cannot continue past. At the end of a recording
    /// with no terminal event the recording itself stopped here, at a wall or because its recorder
    /// was killed, so replay ends here too, as `Outcome::Incomplete`. Anywhere else it is a
    /// divergence (exit 3), as it always was, with a wall's marker made readable.
    fn end_or_diverge(&mut self, d: Divergence) -> Result<ReplayReport, Divergence> {
        match self.incomplete_end(d)? {
            (Some(u), _) => Ok(replay_report(&mut self.console, &self.b, Outcome::Incomplete(u.what))),
            (None, at) => Ok(replay_report(&mut self.console, &self.b, Outcome::Incomplete(at))),
        }
    }

    /// At the end of a recording whose recorder was stopped while the program waited on another program: every record is consumed and nothing can run.
    pub fn at_stopped_end(&self) -> bool { self.idx >= self.events.len() && !trace_complete(&self.events) && self.b.stopped_while_waiting() }

    /// Whether a stop replay cannot continue past is the end of a recording without an ending, and which end:
    /// `(Some(wall), _)` when replay met a wall itself, `(None, at)` with the landmark and pc when the recording
    /// simply stops. Anywhere else it is the divergence, with a wall's marker made readable.
    fn incomplete_end(&self, mut d: Divergence) -> Result<(Option<Unsupported>, String), Divergence> {
        let wall = Unsupported::from_marked(&d.detail);
        // M50 (C2): a wall met while replaying the recording's LAST landmark is where the recording
        // stopped too. Some record arms append their landmark and refuse after it (the unmask arm's
        // `take_pending_delivery`), so replay meets the same wall one step before the end.
        let at_end = self.idx >= self.events.len()
            || (wall.is_some() && self.idx + 1 == self.events.len());
        if at_end && !trace_complete(&self.events) {
            // A recorder stopped while the program waited on another program: replay, which has nobody to wait for, calls that a deadlock. It is where the
            // recording stops, like any other cut.
            let wall = wall.filter(|_| !self.b.stopped_while_waiting());
            let at = match &wall {
                Some(u) => u.what.clone(),
                None => format!("landmark {} (pc {:#x})", d.landmark, d.pc),
            };
            return Ok((wall, at));
        }
        if let Some(u) = wall {
            d.detail = format!("refused on replay, though the recording continued past it: {}", u.what);
        }
        Err(d)
    }

    /// M66 (D9): `advance`, for a debugger, which opens a recording without an ending and goes to its end. A stop
    /// `advance` cannot continue past at that end, which `replay` reports as `Outcome::Incomplete`, is
    /// `Advance::Exited` here: with `Outcome::Refused` when replay met a wall itself (the wall, structured), and with
    /// `Outcome::Incomplete` when the recording simply stops. A wall's panic in code record and replay share is
    /// caught as `replay` catches it. Anywhere else the divergence is returned as `advance` returns it.
    pub fn advance_or_end(&mut self) -> Result<Advance, Divergence> {
        let d = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.advance())) {
            Ok(Ok(adv)) => return Ok(adv),
            Ok(Err(d)) => d,
            Err(payload) => match Unsupported::from_panic(payload.as_ref()) {
                Some(u) => Divergence { landmark: self.landmark(), pc: self.pc(), detail: u.marked() },
                None => std::panic::resume_unwind(payload),
            },
        };
        let outcome = match self.incomplete_end(d)? {
            (Some(u), _) => Outcome::Refused(u),
            (None, at) => Outcome::Incomplete(at),
        };
        Ok(Advance::Exited(replay_report(&mut self.console, &self.b, outcome)))
    }

    pub fn open(trace_path: &Path) -> Result<Self, String> {
        Self::open_decoded(&DecodedTrace::load(trace_path)?)
    }

    /// M40: `open` over an already-decoded trace (the debugger's hot path). Same contract and the
    /// same error strings; only the file read moved out.
    pub fn open_decoded(trace: &DecodedTrace) -> Result<Self, String> {
        // open_checked kept every whole, CRC-valid record and dropped a torn/corrupt tail; an
        // empty/torn trace or a lost leading Snapshot each become a named error (the caller turns
        // it into a landmark-0 Divergence, exit 3) rather than a panic.
        let events = Rc::clone(&trace.events);
        if events.is_empty() {
            return Err("empty/torn trace: no readable records".into());
        }
        // Rebuild the guest from the snapshot's exact regions (includes stack + trampoline);
        // restore maps only those regions and re-establishes fixed sysregs + captured registers.
        let b = match events.first() {
            Some(Event::Snapshot { regs, mem }) => Box_::restore(mem, regs),
            _ => return Err("trace missing leading Snapshot".into()),
        };
        // events[0] is the initial snapshot; the first landmark to consume is events[1].
        Ok(ReplaySession { b, events, wakes: Rc::clone(&trace.wakes), wakes_offered: BTreeSet::new(), outside: Rc::clone(&trace.outside), outside_applied: BTreeSet::new(), idx: 1, console: Console::default(), guest_task_port: None,
                           truncated: trace.truncated })
    }

    /// Final review part 2, I2: the signal of a C5 terminal waiting at the cursor, if one is. An exec that releases a
    /// fatal pending signal appends the `Exec` and then the terminal `Signal` with nothing between, and replay
    /// finishes the `Exec` before the terminal (the `Exec` mirror checks that the box's release names that signal).
    /// A `Signal` straight after an `Exec` is never anything else: the new image runs dyld's syscalls before any
    /// raise. Derived from the position rather than held in a field, so a checkpoint taken at `(n, 0)` carries it.
    pub fn terminal_pending(&self) -> Option<u64> {
        match (self.events.get(self.idx.checked_sub(1)?), self.events.get(self.idx)) {
            (Some(Event::Exec { .. }), Some(Event::Signal { sig, .. })) => Some(*sig),
            _ => None,
        }
    }

    /// M51 §3g (C5): consume a terminal `Event::Signal` and the final snapshot, and end the replay.
    /// The kill mirror's fatal raise and the `abort_with_payload` arm both end here, so this holds
    /// that landmark's `verify_thread`, and the call-site count stays seven.
    fn signal_terminal(&mut self, sig: u64, pc: u64) -> Result<Advance, Divergence> {
        match self.events.get(self.idx) {
            Some(Event::Signal { sig: rsig, pc: rpc, thread: rthread }) => {
                let (rsig, rpc, rthread) = (*rsig, *rpc, *rthread);
                if sig != rsig || pc != rpc {
                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                        "signal mismatch: live (sig={sig}, pc={pc:#x}) != recorded (sig={rsig}, pc={rpc:#x})") });
                }
                // M16 Task 8: Event::Signal's `thread` is the RAISING thread, checked against the
                // CALLER (`verify_thread`), not a kill's target: a terminal disposition kills the
                // whole process, and the event pins down where it stopped. Placed after the sig/pc
                // compare so a genuine divergence reports as itself.
                self.verify_thread(rthread, pc)?;
                match self.events.get(self.idx + 1) {
                    Some(Event::Snapshot { mem: final_mem, .. }) => {
                        if let Some(d) = self.b.diff_memory(final_mem) {
                            return Err(Divergence { landmark: self.idx + 1, pc, detail: d });
                        }
                        Ok(Advance::Exited(replay_report(&mut self.console, &self.b, Outcome::Signal { sig: rsig })))
                    }
                    other => Err(Divergence { landmark: self.idx + 1, pc,
                        detail: format!("expected final memory Snapshot after Signal, got {other:?}") }),
                }
            }
            other => Err(Divergence { landmark: self.idx, pc,
                detail: format!("expected recorded Signal, got {other:?} (live: sig={sig})") }),
        }
    }

    /// M55 §3f: the post-classification handling of a raise, on replay: the mirror of `record_raise`, shared by
    /// the `kill` and `__pthread_kill` mirror and SIGPIPE's. `Some` is a result to return; `None` means the
    /// raise left nothing more to consume (pended or ignored) and the caller finishes the call's landmark.
    ///
    /// `call` is `Some((num, args))` for a `kill`: its `Syscall` landmark is still ahead, so a delivery
    /// checks it (this is that arm's `verify_thread` site) and a terminal replaces it. It is `None` for
    /// SIGPIPE, whose write landmark the generic tail has applied: a terminal or a delivery then consumes it
    /// first. `ret`/`err` are the raising call's return, which a handler's frame on its thread shows.
    #[allow(clippy::too_many_arguments)]
    fn mirror_raise(&mut self, call: Option<(u64, [u64; 8])>, target: usize, sig: u64, kind: retrace_box::RaiseKind,
                    si_code: u64, kernel: bool, pc: u64, ret: u64, err: bool) -> Result<Option<Advance>, Divergence> {
        use retrace_box::RaiseKind as K;
        match kind {
            // F-2: a marked wall, so `end_or_diverge` reads it as the incomplete recording's end.
            K::Refuse => Err(Divergence { landmark: self.idx, pc, detail: retrace_arch::wall(
                retrace_arch::WallCategory::Signals, self.b.refuse_raise_text(target, sig)) }),
            K::Pend => {
                if kernel { self.b.threads_mut().pend_kernel(target, sig); } else { self.b.threads_mut().pend(target, sig); }
                Ok(None)
            }
            K::Ignore => Ok(None),
            K::Terminate => {
                if call.is_none() { self.consume_landmark(); }
                self.signal_terminal(sig, pc).map(Some)
            }
            K::Deliver | K::Interrupt => {
                // M12: record appended TWO events at this one stop, the Syscall then the delivery, so both are
                // consumed here.
                if let Some((num, args)) = call {
                    match self.events.get(self.idx) {
                        Some(Event::Syscall { num: rn, args: ra, thread: rthread, .. }) if *rn == num && *ra == args => {
                            // This arm consumes a recorded Event::Syscall landmark and RETURNS before the
                            // generic dispatch, so it needs its own thread-oracle call (`verify_thread`'s doc).
                            self.verify_thread(*rthread, pc)?;
                        }
                        other => return Err(Divergence { landmark: self.idx, pc, detail:
                            format!("expected the recorded caught raise, got {other:?} (live: num={num}, args={args:?})") }),
                    }
                }
                self.consume_landmark();
                // Record completes the raising call BEFORE building the frame (spikes/sigraisex0.c).
                self.b.complete_syscall_before_delivery(ret, err);
                // M53 §3f (C2): the same interruption record makes, ahead of the same frame.
                if kind == K::Interrupt { self.b.interrupt_for_signal(target); }
                self.mirror_delivery(target, sig, si_code, 0, 0, 0, pc).map(Some)
            }
        }
    }

    /// M12: recompute a signal delivery and byte-compare the frame against the recorded landmark.
    /// That comparison **is** the divergence check (symmetry rule 1) — an asymmetry between
    /// record's delivery arms and these mirrors surfaces here as a named divergence instead of as
    /// silent corruption of the guest's stack.
    ///
    /// Comparing after `deliver_signal_to` has written is too late to prevent the write but not too
    /// late to detect it: the session has not advanced, so a mismatch aborts replay at the right
    /// landmark with both byte strings in hand.
    ///
    /// M16 Task 8: `tid` is the RECEIVING thread, and every call site recomputes its own — the
    /// raise mirror through `thread_of_port`, the fault mirror as the current thread. One shared
    /// helper rather than a per-arm copy precisely because it owns the byte-compare that IS the
    /// divergence check: two copies could drift while both stayed green, which is the defect M13
    /// Task 8 shipped. The recorded `thread` tag is compared against `tid` here, after the frame
    /// compare, so a genuine frame divergence still reports as itself.
    // The parameter list is `deliver_signal_to`'s, verbatim, plus the `pc` every Divergence needs
    // to name its landmark. Symmetry rule 1 is "the same method with the same arguments", so
    // bundling them into a struct here would put a translation step on exactly the path whose
    // whole job is to have none.
    #[allow(clippy::too_many_arguments)]
    fn mirror_delivery(&mut self, tid: usize, sig: u64, si_code: u64, si_addr: u64, esr: u64,
                       far: u64, pc: u64)
        -> Result<Advance, Divergence> {
        let (rsig, rwrites, rthread) = match self.events.get(self.idx) {
            Some(Event::SignalDelivery { sig: rsig, writes, thread, .. }) =>
                (*rsig, writes.clone(), *thread),
            other => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                "expected recorded SignalDelivery, got {other:?} (live: sig={sig} far={far:#x})") }),
        };
        // Fast-follow: refuse an undeliverable target with a named `Divergence` rather than let
        // `deliver_signal_to`'s own assertion abort the process. Same condition and the same single
        // definition in `Box_`; only the reaction differs. On this side the condition means the
        // live schedule put the target in a state the recorded schedule did not — a divergence,
        // which is precisely what this function exists to report.
        //
        // Unreachable by trace mutation for the same structural reason as the port-resolution arm
        // in `advance`'s raise mirror (see its comment): the target's state is recomputed from the
        // live schedule, which no recorded field steers.
        //
        // M17 Task 7 un-parked `sigblocked_e2e`, so this FUNCTION is now genuinely called — via
        // replay's `SYS_ULOCK_WAKE` arm, on the woken-delivery path. But the Err branch above it is
        // still not exercised, for a different reason than "the gate can't run": it now can, and it
        // is not this arm that it reaches. `deliver_to` (both dispatch loops') is filtered from
        // `woken`, which `guest_ulock_wake`'s own `unblock_waiters_on` has already transitioned to
        // Runnable as part of the SAME call that produced `woken` — so every `wtid` this function is
        // called with is already Runnable, on record and replay alike, before `check_deliverable`
        // ever runs. Firing this arm needs a genuine live/recorded schedule mismatch, which this
        // gate's own correct schedule cannot produce by construction — same as the port-resolution
        // arm it echoes. Ruling out that mismatch is the gate's job, not manufacturing one.
        if let Err(d) = self.b.check_deliverable(tid) {
            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                "signal delivery target not deliverable on replay: {d}") });
        }
        // M55 §3f, Ruling T4-a: the one value replay takes from the recording verbatim. A kernel-raised
        // signal's `si_pid` is the recorder's own host pid (the guest's `getpid` is forwarded), which a replay
        // process cannot recompute (as M23's `ServiceGetSpecialPort` reply). It is scoped: only a recorded
        // frame whose `si_code` (siginfo bytes 8..12) is 0 supplies it, only its four `si_pid` bytes (12..16)
        // are taken, it is cleared as soon as `deliver_signal_to` returns, and every other byte of the frame is
        // still compared below.
        let rpid = rwrites.first().and_then(|r| {
            let code = u32::from_le_bytes(r.bytes.get(8..12)?.try_into().unwrap());
            // F-4: only a recorded SIGPIPE delivery supplies it.
            if code != 0 || sig != retrace_arch::SIGPIPE { return None; }
            Some(u32::from_le_bytes(r.bytes.get(12..16)?.try_into().unwrap()))
        });
        self.b.sigtable_mut().set_pid_override(rpid);
        let (mine, _resume_pc) = self.b.deliver_signal_to(tid, sig, si_code, si_addr, esr, far);
        self.b.sigtable_mut().set_pid_override(None);
        if sig != rsig || mine != rwrites {
            // Name the first differing byte: a frame mismatch is usually one field, and the
            // offset identifies which one far faster than two 976-byte dumps do.
            let where_ = mine.first().zip(rwrites.first()).and_then(|(m, r)| {
                m.bytes.iter().zip(r.bytes.iter()).position(|(a, b)| a != b)
                    .map(|i| format!("; first differing byte at frame+{i}: recomputed {:#04x} != \
                                      recorded {:#04x}", m.bytes[i], r.bytes[i]))
            }).unwrap_or_default();
            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                "signal frame mismatch: live sig={sig} recorded sig={rsig}; recomputed {} bytes at \
                 {:#x}, recorded {} bytes at {:#x}{where_}",
                mine.first().map_or(0, |r| r.bytes.len()), mine.first().map_or(0, |r| r.ipa),
                rwrites.first().map_or(0, |r| r.bytes.len()), rwrites.first().map_or(0, |r| r.ipa)) });
        }
        // M16 Task 8: and the RECEIVER must match too. Ordered AFTER the frame compare on purpose:
        // delivering to the wrong thread builds the frame on the wrong stack, so the frame compare
        // is the more specific report of the same fault and must not be masked by this one. Note
        // this tag is NOT the caller — for `pthread_kill(child, sig)` the recorded Syscall landmark
        // names the caller and this one names the target, and they differ.
        if rthread != tid as u32 {
            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                "signal delivery thread mismatch: live {tid}, recorded {rthread} — the signal was \
                 delivered to a different thread than the recording did") });
        }
        self.finish_event()
    }

    /// M15 Task 4, fix round 1: the thread comparison shared by every point in `advance` that
    /// consumes a recorded landmark and returns before reaching the generic dispatch below (itself
    /// one of the call sites). There are TEN now (the eighth is `Event::Exec`'s mirror, the ninth the park landmark's, the tenth an outside wake's, which is not
    /// a call of this function: see `finish_event`), not three — each added because a new
    /// mirror was found to return before ever reaching the generic dispatch, so it needed its own
    /// call:
    ///   - M15 Task 4's original three: the generic dispatch below (`Event::Syscall`), the
    ///     caught-raise mirror (`Disposition::Handler` under `SYS_KILL` / `SYS_PTHREAD_KILL`), and
    ///     the `SYS_SIGRETURN` mirror. A threaded guest that also takes a caught signal is the only
    ///     guest shape that ever reaches either of the latter two, so a hole in just those two paths
    ///     was invisible to every gate that doesn't combine both — which is exactly how the first
    ///     cut of this check missed them.
    ///   - M16 Task 8's fourth, whose landmark is not an `Event::Syscall` at all: the terminal-raise
    ///     mirror's `Event::Signal`, whose `thread` the trace format also defines as the RAISING
    ///     thread.
    ///   - M16 Task 9's fifth: the sigprocmask/pthread_sigmask mask mirror, hoisted into its own arm.
    ///   - M16 Task 11's sixth and seventh: the `Exit` and `Crash` mirrors.
    ///
    /// Each call site invokes this AFTER its own local comparison (num/args, sig/pc, exit code, or
    /// crash triple), for the same reason the check is ordered that way inline: a genuine mismatch
    /// should be reported as itself, not masked by the thread mismatch it caused.
    ///
    /// What this helper never checks is a `SignalDelivery`'s tag — that one names the RECEIVER,
    /// which for `pthread_kill(child, sig)` is a different thread from the caller, so it is compared
    /// against the recomputed target inside `mirror_delivery` instead.
    fn verify_thread(&self, rthread: u32, pc: u64) -> Result<(), Divergence> {
        if self.current_thread() != rthread {
            return Err(self.thread_divergence(rthread, self.b.threads().current(), pc));
        }
        Ok(())
    }

    /// The divergence a thread tag that does not match is, in one text: `verify_thread`'s nine sites report it through
    /// `verify_thread`, and `finish_event` reports an outside wake's through this directly (M66, the tenth site: a wake is not a
    /// landmark, so no arm of `advance` is its own). `landmark` is `self.idx`, the event being consumed or, for a wake, the
    /// number of events before it.
    fn thread_divergence(&self, recorded: u32, actual: usize, pc: u64) -> Divergence {
        Divergence { landmark: self.idx, pc, detail: format!(
            "thread {actual} on replay, {recorded} recorded — the schedule diverged. Two \
             threads running the same code issue identical (num, args), which \
             is exactly the case this check exists to catch") }
    }

    /// M62 (§12.6): consume the event at `idx`. A `Syscall` first advances the clock by its recorded host
    /// time, after the landmark's own handling and before any settle, as record does at its loop top.
    /// The one place replay moves `idx` past a `Syscall`: `finish_event` and every by-hand site use it.
    fn consume_landmark(&mut self) {
        if let Some(Event::Syscall { clock, .. }) = self.events.get(self.idx) { self.b.advance_clock(*clock); }
        self.idx += 1;
    }

    /// Finish consuming one trace event (through `consume_landmark`, so a `Syscall`'s clock is added): report it — as `WatchSyscall` if this event's
    /// applied writes overlapped an armed watch range (the event is consumed identically either
    /// way; only the report differs), else as plain `Event`.
    ///
    /// M41 §3a: then settle the schedule, so that at the position this event leads to, (n, 0),
    /// `pc()` and `current_thread()` name the instruction the next step retires and the thread that
    /// retires it — after a blocking event, the INCOMING thread. Ordered AFTER the `WatchSyscall`
    /// tag is taken, because a syscall's write belongs to the thread that issued it. Every dispatch
    /// path that reports `Event` or `WatchSyscall` returns through here (M41 spec §3a) — the
    /// terminal `Exit`/`Signal`/`Crash` arms consume an event too but report `Exited` directly,
    /// never settling here — and each arm's `verify_thread` has already run, so the divergence
    /// oracle still compares the issuing thread. Record never calls this; its `run()` makes the
    /// same switch on entry.
    ///
    /// M66 (D3): the order here is the contract for an outside wake, the host's side of the schedule that record wrote beside the
    /// landmark whose settle took it:
    ///   1. consume the landmark (so `idx` is the number of events before the wake that follows it);
    ///   2. remember `before`, the thread that blocked or exited, which the wake's `thread` names;
    ///   3. hand the settle the wake recorded for this `idx` (`set_replay_wake`), and settle;
    ///   4. a settle error is a divergence as ever, but a wake the box could not fit (a descriptor nothing waits on, a wake that wakes
    ///      nobody) is reported first, as the recording's mismatch and not as the deadlock it leaves behind;
    ///   5. a wake the settle took is compared with `before` (the tenth thread-identity site, after the box compared the rest);
    ///   6. a wake the settle left is a divergence: where the recording took one, replay must have made the same decision.
    fn finish_event(&mut self) -> Result<Advance, Divergence> {
        self.consume_landmark();
        let mut adv = match self.b.take_syscall_watch_hit() {
            Some((watched, _ipa)) => Advance::WatchSyscall { watched, thread: self.current_thread() },
            None => Advance::Event,
        };
        // M66 (D3): the wake record took at this scheduling point, if it took one, is handed to the settle that follows the
        // landmark it came after. `wakes` is keyed by the number of events before each wake, which is `idx` now that the
        // landmark is consumed. (Setting `None` clears a wake an earlier settle left unread.) `before` is the thread that
        // blocked or exited, which the wake's `thread` names: the settle switches away from it.
        let before = self.b.threads().current();
        let wake = self.wakes.get(&self.idx).cloned();
        let wake_thread = wake.as_ref().map(|w| w.thread);
        if wake.is_some() { self.wakes_offered.insert(self.idx); }
        self.b.set_replay_wake(wake);
        // M50 (B5): a deadlock after the last landmark is where an incomplete recording stopped, which
        // `replay()` reads from the marker; anywhere else it is a divergence.
        let settled = self.b.settle_schedule();
        // M66: a wake whose descriptors nobody waits on here, or that wakes nobody, is the recording's disagreement with this replay and
        // is reported before anything the settle made of it (a deadlock it left behind is that disagreement's consequence).
        if let Some(why) = self.b.take_wake_mismatch() {
            return Err(Divergence { landmark: self.idx, pc: self.b.position(), detail: why });
        }
        if let Err(u) = settled {
            // A wake the settle did not take, ahead of the stop it met, is the better account of it.
            if wake_thread.is_some() && self.b.take_replay_wake().is_some() {
                return Err(self.wake_left_over());
            }
            // Where a recorder was stopped while the program waited on another program, the last landmark itself is whole: the position after it is one the debugger
            // can stand at, step windows from and search back from. The next `advance` meets the stop and ends there.
            if !self.at_stopped_end() {
                return Err(Divergence { landmark: self.idx, pc: self.b.position(), detail: u.marked() });
            }
        }
        if let Some(recorded) = wake_thread {
            // M66, the tenth thread-identity site (CLAUDE.md, symmetry rule 3): a wake is consumed here and not in an arm of `advance`,
            // after the box compared everything else about it (what it names, where it was taken). A wake the settle did not take is
            // left over, and one it took names the thread the settle began on, or the schedule has diverged.
            if self.b.take_replay_wake().is_some() { return Err(self.wake_left_over()); }
            if recorded as usize != before {
                let mut d = self.thread_divergence(recorded, before, self.b.position());
                d.detail = format!("the outside wake after event {}: {}", self.idx, d.detail);
                return Err(d);
            }
        }
        // Another process's bytes, where record compared the mapped files: after this landmark, with the schedule settled
        // (and after a wake at the same position), before the program runs on.
        if let Some(write) = self.outside.get(&self.idx) {
            if write.after != self.idx as u64 {
                return Err(Divergence { landmark: self.idx, pc: self.b.position(), detail: format!(
                    "the outside write after event {} is recorded as the one after event {}: it was moved", self.idx, write.after) });
            }
            if write.thread as usize != before {
                let mut d = self.thread_divergence(write.thread, before, self.b.position());
                d.detail = format!("the outside write after event {}: {}", self.idx, d.detail);
                return Err(d);
            }
            if let Some(why) = self.b.apply_outside(&write.writes, &write.replaced) {
                return Err(Divergence { landmark: self.idx, pc: self.b.position(), detail: format!(
                    "the outside write after event {}: {why}", self.idx) });
            }
            self.outside_applied.insert(self.idx);
            // A watchpoint on a byte another process changed stops here, as on a kernel write.
            if let (Some((watched, _)), Advance::Event) = (self.b.take_syscall_watch_hit(), &adv) {
                adv = Advance::WatchSyscall { watched, thread: before as u32 };
            }
        }
        Ok(adv)
    }

    /// At the end of a plain replay, an outside write in the recording that no landmark reached.
    fn unreached_outside_write(&self) -> Option<Divergence> {
        let k = *self.outside.keys().find(|k| !self.outside_applied.contains(k))?;
        Some(Divergence { landmark: self.idx, pc: self.b.position(), detail: format!(
            "the recording has an outside write after event {k} where this replay reached no landmark") })
    }

    /// M66: at the end of a plain replay, a wake in the recording that no settle was ever handed, which can only be one the recording
    /// holds where no scheduling point of this run is: after its last event, or between a landmark and the event recorded with it.
    fn unreached_wake(&self) -> Option<Divergence> {
        let k = *self.wakes.keys().find(|k| !self.wakes_offered.contains(k))?;
        Some(Divergence { landmark: self.idx, pc: self.b.position(), detail: format!(
            "the recording has an outside wake after event {k} where this replay reached no scheduling point") })
    }

    /// M66: a recorded wake that this replay's settle did not take at its point: it made no scheduling decision there (the landmark
    /// blocked nothing), or the one it made looked elsewhere. Where the recording took a wake, replay must too.
    fn wake_left_over(&self) -> Divergence {
        Divergence { landmark: self.idx, pc: self.b.position(), detail: format!(
            "the recording has an outside wake after event {} where this replay made no matching scheduling decision", self.idx) }
    }

    /// Consume exactly ONE trace event (returning `Advance::Event`), or drive the guest to a
    /// terminal outcome — `exit` OR a crash — (returning `Advance::Exited`, carrying the
    /// `ReplayReport` whose `outcome` field discriminates which). Non-event stops — a cache-window
    /// page-in or a reservation commit — are handled internally and the guest re-run, so `advance`
    /// returns only on event consumption or a terminal outcome. Once it has returned
    /// `Advance::Exited` the run is complete; calling `advance` again is unspecified (the guest is
    /// past its final landmark) — callers must not.
    pub fn advance(&mut self) -> Result<Advance, Divergence> {
        // Final review part 2, I2: the C5 terminal's second step. The exec's own landmark is consumed and the
        // guest has not moved since, so the terminal is reported from here and no guest instruction runs.
        if let Some(sig) = self.terminal_pending() {
            let pc = self.b.position();
            return self.signal_terminal(sig, pc);
        }
        loop {
            match self.b.run() {
                Stop::Syscall { num, args } => {
                    let pc = self.b.position();
                    // M65 §3e, R-T6-parklandmark: the mirror of record's first arm. The same call with the same
                    // arguments decides from the model, so a call record parked is parked here, and the recording's next
                    // event must be its park landmark. A park the recording lacks, or a recorded park this replay does not
                    // make, is a divergence.
                    //
                    // M66: a call whose park depends on the host (another program's connection, or a listener with no
                    // in-program connection pending) takes the recording's answer: parked after `sent` bytes when the next
                    // event is this call's `OutsideParked`, not parked otherwise.
                    let verdict = if self.b.park_needs_recording(num, args) {
                        ParkVerdict::Recorded(match self.events.get(self.idx) {
                            Some(Event::Syscall { num: rn, args: ra, net: Some(NetNote::OutsideParked { sent }), .. })
                                if *rn == num && *ra == args => Some(*sent),
                            _ => None,
                        })
                    } else { ParkVerdict::Decide };
                    let parks = self.b.park_socket_call(num, args, verdict)
                        .map_err(|m| Divergence { landmark: self.idx, pc, detail: m })?;
                    let recorded = self.events.get(self.idx);
                    let recorded_park = matches!(recorded, Some(Event::Syscall { net: Some(NetNote::Parked | NetNote::OutsideParked { .. }), .. }));
                    if parks != Park::No {
                        let want = match parks { Park::Outside { sent } => NetNote::OutsideParked { sent }, _ => NetNote::Parked };
                        let taken: Vec<Region> = match recorded {
                            Some(Event::Syscall { num: rn, args: ra, thread: rthread, net: Some(rnote), writes, .. })
                                if *rn == num && *ra == args && *rnote == want => {
                                // The ninth `verify_thread` site: this arm consumes a landmark and returns.
                                self.verify_thread(*rthread, pc)?;
                                // M66: the bytes of a `recv(MSG_WAITALL)` piece are judged against the piece's own buffer (`park_writes_fit`); the
                                // call's other writes, such as `recvfrom`'s address length, are applied as recorded.
                                let sent = if let Park::Outside { sent } = parks { sent } else { 0 };
                                let window = self.b.park_piece_window(num, args, sent);
                                if !park_writes_fit(writes, window, sent) {
                                    let held: u64 = writes.iter().map(|r| r.bytes.len() as u64).sum();
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "the recording's park landmark for syscall {num} carries {held} bytes of writes ({} regions), which do not fit the {sent} bytes \
                                         the call took in a piece into {window:?}", writes.len()) });
                                }
                                writes.clone()
                            }
                            other => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                "this call parks its thread on replay (num={num}, args={args:?}, {want:?}), but the recording has {other:?}") }),
                        };
                        self.b.apply_and_return(args[0], false, &taken);
                        return self.finish_event();
                    }
                    if recorded_park {
                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                            "the recording parked its thread at {recorded:?}, but this call does not park on replay (num={num}, args={args:?})") });
                    }
                    if num == SYS_EXIT {
                        // Verify Exit, then the final-memory landmark.
                        match self.events.get(self.idx) {
                            Some(Event::Exit { code, thread: rthread }) => {
                                if args[0] != *code {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("exit code mismatch: live {} != recorded {}", args[0], code) });
                                }
                                // M16 Task 11: the thread oracle (see `verify_thread`'s doc). Placed
                                // AFTER the exit-code compare above, not before, for the usual
                                // reason: a genuine code mismatch should be reported as itself, not
                                // masked by the thread mismatch it caused.
                                self.verify_thread(*rthread, pc)?;
                                // M24 G2: the mirror of record's clean-exit guard (see
                                // `assert_no_stranded_signals`, called at the record arm above).
                                // Replay can strand a signal record did not -- a seek or
                                // `from_checkpoint` can land past the `__ulock_wake` a pended signal
                                // was waiting to materialise at -- and without this that replay
                                // exits 0 in silence. A signal that vanishes is the one class the
                                // divergence oracle structurally cannot see, because both sides
                                // agree; it has to be caught by a guard, and the guard has to exist
                                // on both sides. Placed AFTER verify_thread for the usual reason.
                                self.b.assert_no_stranded_signals();
                                match self.events.get(self.idx + 1) {
                                    Some(Event::Snapshot { mem: final_mem, .. }) => {
                                        if let Some(d) = self.b.diff_memory(final_mem) {
                                            return Err(Divergence { landmark: self.idx + 1, pc, detail: d });
                                        }
                                        return Ok(Advance::Exited(replay_report(&mut self.console, &self.b,
                                            Outcome::Exit { code: *code })));
                                    }
                                    other => return Err(Divergence { landmark: self.idx + 1, pc,
                                        detail: format!("expected final memory Snapshot, got {other:?}") }),
                                }
                            }
                            other => return Err(Divergence { landmark: self.idx, pc,
                                detail: format!("expected recorded Exit, got {other:?}") }),
                        }
                    }
                    // M11 mirror of record's terminal raise. Structure copied from the Exit verify
                    // above: compare the event, then the final-memory landmark. A signal arrives as
                    // a Stop::Syscall, not a Stop::Fault, so this must sit BEFORE the generic
                    // recorded-Event::Syscall lookup — mirroring how record's raise arm precedes its
                    // generic arm. Placing it after yields "expected recorded syscall, got Signal",
                    // a confusing divergence that looks like a recording bug and is a dispatch bug.
                    //
                    // The disposition is recomputed from the REPLAY-side table, which the serviced
                    // mirrors below keep in step. That is what makes the sigign guest replay
                    // correctly: without the sigaction mirror this table would still read Dfl for
                    // SIGABRT and would wrongly terminate a guest that had ignored it.
                    // M51 §3g (C4): signal 0 is answered, not raised; the generic dispatch below applies the answer.
                    if (num == retrace_arch::SYS_KILL || num == retrace_arch::SYS_PTHREAD_KILL) && Box_::invalid_signal(args[1]) {
                        // M53 Ruling T5-badsig: record answered EINVAL; the generic dispatch applies it, once
                        // the recorded answer is checked to be that.
                        match self.events.get(self.idx) {
                            Some(Event::Syscall { ret, err, .. }) if *ret == retrace_arch::EINVAL && *err => {}
                            other => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                "a signal outside 0..=31 ({:#x}) is EINVAL, but the recording has {other:?}", args[1]) }),
                        }
                    } else if (num == retrace_arch::SYS_KILL || num == retrace_arch::SYS_PTHREAD_KILL) && args[1] != 0
                        && !(num == retrace_arch::SYS_KILL && self.b.live_child(args[0])) {
                        // M16 Task 8: resolve the TARGET by the same route record used — the same
                        // `Box_` methods with the same arguments (symmetry rule 1), which is what
                        // makes "both sides pick the same thread" true by construction. Recomputed,
                        // never read out of the recording: consuming the recorded `thread` would
                        // leave replay unable to disagree with record, i.e. would delete the
                        // divergence check while leaving a gate that still passed. `thread_of_port`
                        // is fail-loud on this side too, deliberately — a "fall back to the current
                        // thread" path here would silently resurrect the exact bug M16 closes.
                        let target = if num == retrace_arch::SYS_PTHREAD_KILL {
                            // Fast-follow: the FALLIBLE form on this side. A port that resolves to
                            // no live thread means retrace's model is wrong on the record side, but
                            // here it means the live schedule disagrees with the recorded one — and
                            // nothing else would name it, because this landmark's own
                            // `verify_thread` checks the CALLER, not the target. Aborting would end
                            // the process with a panic where every other replay-side failure
                            // reports a `Divergence` at its landmark. The scan itself is unchanged
                            // and shared with record, so symmetry rule 1 still holds.
                            //
                            // NOT reachable by trace mutation, and the reason is structural rather
                            // than a gap in the fixtures: this mirror resolves the LIVE `args[0]`,
                            // and every mirror likewise recomputes from live guest state — the trace
                            // supplies recorded values only to compare against. So no recorded field
                            // exists whose corruption makes the replay-side table disagree with the
                            // port the live guest passes. Measured, not assumed (see
                            // `.superpowers/sdd/kport-probe-findings.md`): main's kport IS covered by
                            // the initial Snapshot's Region, but libpthread rewrites it with a plain
                            // guest store that replay re-executes, so the corruption does not
                            // survive; the child's kport is covered by no Region at all, because
                            // `guest_bsdthread_create`'s write is deliberately never recorded. This
                            // arm therefore fires only when retrace itself has a real schedule bug —
                            // exactly the case where a named landmark beats a process abort.
                            match self.b.try_thread_of_port(args[0] as u32) {
                                Ok(t) => t,
                                Err(d) => return Err(Divergence { landmark: self.idx, pc, detail:
                                    format!("pthread_kill target unresolvable on replay: {d}") }),
                            }
                        } else {
                            // kill names the process, not a thread. M53 §3f: a process-directed
                            // signal reaches the first live thread that does not mask it, main first (t0 M8
                            // and its Correction), exactly as record picks it.
                            self.b.process_signal_target(args[1])
                        };
                        let sig = args[1];
                        let kind = self.b.classify_raise(target, sig);
                        // M16 Task 8: record tests the TARGET's mask FIRST and only then consults the disposition
                        // (`classify_raise` does both). The handling after it is `mirror_raise`, which SIGPIPE's
                        // mirror shares; a pended or ignored raise falls through to the generic dispatch below,
                        // which verifies (num, args), checks the thread tag and applies the recorded return.
                        if let Some(adv) = self.mirror_raise(Some((num, args)), target, sig, kind,
                                                             retrace_arch::SI_USER, false, pc, 0, false)? {
                            return Ok(adv);
                        }
                    }
                    // M51 §3g (R10, C5): the mirror of record's abort_with_payload arm. Its terminal
                    // is the kill mirror's, through the same helper.
                    if num == retrace_arch::SYS_ABORT_WITH_PAYLOAD {
                        return self.signal_terminal(retrace_arch::SIGABRT, pc);
                    }
                    // M12 mirror of record's sigreturn arm. Its OWN arm rather than a hook inside
                    // the serviced block below, mirroring record: sigreturn returns no value, so it
                    // must not go through apply_and_return, which would overwrite the x0 and pc
                    // just restored from the frame (Task 5's carry-forward, on this side too).
                    if num == retrace_arch::SYS_SIGRETURN {
                        match self.events.get(self.idx) {
                            Some(Event::Syscall { num: rn, args: ra, thread: rthread, .. })
                                if *rn == num && *ra == args => {
                                // M15 Task 4, fix round 1: this arm consumes a recorded
                                // Event::Syscall landmark and RETURNS before ever reaching the
                                // generic dispatch below, so it needs its own call to the thread
                                // oracle — see `verify_thread`'s doc.
                                self.verify_thread(*rthread, pc)?;
                            }
                            other => return Err(Divergence { landmark: self.idx, pc, detail:
                                format!("expected recorded sigreturn, got {other:?} \
                                         (live args={args:?})") }),
                        }
                        if retrace_arch::is_sigreturn_altstack_flag(&args) { self.b.sigreturn_altstack_flag(); }
                        else { self.b.sigreturn_restore(args[0], args[2]); }
                        return self.finish_event();
                    }
                    // M16 Task 9 mirror of record's mask arm — and its OWN arm, rather than the
                    // hook inside the serviced block below where it lived until this task. It had
                    // to be HOISTED: record now appends TWO landmarks at an unmasking call (the
                    // ordinary Syscall, then the materialised SignalDelivery), and the serviced
                    // block ends by falling through to `finish_event()`, which consumes exactly
                    // ONE. Left there, the delivery landmark is met by the next unrelated stop and
                    // reports as "expected recorded syscall, got SignalDelivery" at some landmark
                    // well past the unmask (measured before the hoist: landmark 280 of the
                    // sigthread trace, whose unmask is at 271) — the same confusing failure the
                    // caught-raise mirror above was written to prevent, and for the same reason.
                    // Hoisted, record's arm and this one are the same shape in the same order, so
                    // symmetry rule 1 is structurally visible here and not merely behavioural.
                    if num == retrace_arch::SYS_SIGPROCMASK
                        || num == retrace_arch::SYS_PTHREAD_SIGMASK {
                        let (rret, rerr, rwrites) = match self.events.get(self.idx) {
                            Some(Event::Syscall { num: rn, args: ra, ret, ret1: _, err, writes,
                                                  thread: rthread, clock: _, net: _ }) if *rn == num && *ra == args => {
                                // This arm consumes a recorded Event::Syscall landmark and RETURNS
                                // before ever reaching the generic dispatch, so — exactly like the
                                // caught-raise and sigreturn mirrors above — it needs its own call
                                // to the thread oracle (see `verify_thread`'s doc). Ordered after
                                // the (num, args) match for the usual reason: report a genuine
                                // syscall divergence as itself, not as the thread mismatch it
                                // caused.
                                self.verify_thread(*rthread, pc)?;
                                (*ret, *err, writes.clone())
                            }
                            other => return Err(Divergence { landmark: self.idx, pc, detail:
                                format!("expected the recorded sigprocmask, got {other:?} \
                                         (live: num={num}, args={args:?})") }),
                        };
                        // M16: the mask belongs to the CALLING (current) thread. Recomputed with
                        // the same `Box_` calls and the same arguments record used, and the oldset
                        // writeback byte-compared against the recording — that comparison IS the
                        // divergence check (symmetry rule 1). The recorded bytes are what
                        // `apply_and_return` then writes, exactly as the generic path does: the
                        // mirror's job is to keep the TABLE in step and prove the bytes match, not
                        // to re-perform the write.
                        let cur = self.current_thread() as usize;
                        let old = if args[1] != 0 {
                            // M51 §3h: record's check, with the same arguments; its refusal is recorded.
                            let Some(bytes) = self.b.read_va_checked(args[1], 4) else {
                                if !refusal_recorded(rret, rerr, &rwrites, retrace_arch::EFAULT, true) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "sigprocmask's set {:#x} is refused on replay, but the recording answered \
                                         ret={rret:#x} err={rerr} with {} write(s)", args[1], rwrites.len()) });
                                }
                                self.b.apply_and_return(rret, rerr, &rwrites);
                                return self.finish_event();
                            };
                            let set = u32::from_le_bytes(bytes.try_into().unwrap());
                            self.b.threads_mut().set_mask_of(cur, args[0], set)
                        } else {
                            self.b.threads().mask_of(cur)
                        };
                        if args[2] != 0 {
                            // M51 §3h: a bad oldset is swallowed (nothing written), as record decides.
                            let mine = if self.b.prepare_reply(args[2], 4) { old.to_le_bytes().to_vec() } else { Vec::new() };
                            let recorded = rwrites.iter().find(|r| r.ipa == args[2])
                                .map(|r| r.bytes.clone()).unwrap_or_default();
                            if mine != recorded {
                                return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "sigprocmask oldset mismatch at {:#x}: recomputed {mine:02x?} \
                                     != recorded {recorded:02x?}", args[2]) });
                            }
                        }
                        self.b.apply_and_return(rret, rerr, &rwrites);
                        // THE ANCHOR's mirror. `take_pending_delivery` is the SAME function record
                        // calls, with the SAME `(b, tid)` — that identity is what makes "both sides
                        // materialise the same signal" true by construction instead of by two
                        // matches that could drift while both stayed green. It CLEARS the bit it
                        // takes, so it is called exactly ONCE per unmask on this side too, and a
                        // signal can never be materialised twice.
                        //
                        // The target is the CALLING thread — the one holding the vCPU — so
                        // `deliver_signal_to`'s Runnable guard is satisfied by construction, the
                        // same argument the record arm states.
                        return match take_pending_delivery(&mut self.b, cur) {
                            Some((psig, _handler)) => {
                                // Consume the Syscall landmark by hand, because this stop consumes
                                // TWO and `finish_event` consumes one: `mirror_delivery` takes the
                                // second. Same shape as the caught-raise mirror above.
                                self.consume_landmark();
                                // Record completes the syscall BEFORE building the frame — the
                                // frame's PSTATE comes from SPSR_EL1, which `apply_and_return`
                                // never writes — so this side must too, or every materialised
                                // delivery diverges on that field.
                                self.b.complete_syscall_before_delivery(0, false);
                                // `mirror_delivery` owns both the frame byte-compare and the
                                // recorded-`thread` comparison; this is its THIRD call site and
                                // deliberately not a fourth copy of that logic. `_handler` is the
                                // recomputed handler entry, unused here for the same reason the
                                // caught-raise mirror does not compare one: the frame bytes are
                                // what the oracle checks.
                                self.mirror_delivery(cur, psig, retrace_arch::SI_USER, 0, 0, 0, pc)
                            }
                            // Nothing materialised — a masking call, a query, or an unmask with an
                            // empty pending set. ONE landmark, finished exactly as the generic
                            // path would have finished it.
                            None => self.finish_event(),
                        };
                    }
                    match self.events.get(self.idx) {
                        Some(Event::Syscall { num: rn, args: ra, ret, ret1, err, writes, thread: rthread, clock: _, net }) => {
                            if num != *rn || args != *ra {
                                return Err(Divergence { landmark: self.idx, pc,
                                    detail: format!("syscall mismatch: live (num={num}, args={args:?}) != recorded (num={rn}, args={ra:?})") });
                            }
                            // M15 Task 4: the thread oracle (see `verify_thread`'s doc for why this
                            // is one of three call sites). Placed AFTER the (num, args) check above,
                            // not before — a genuine syscall divergence usually also produces a
                            // thread mismatch (the wrong thread issuing the wrong call), and it must
                            // be reported as the syscall divergence it is rather than masked by a
                            // thread error it caused. This is the check M14's Status section named
                            // as the oracle's sharpest limit: two threads running the SAME code
                            // issue byte-identical (num, args), so without this, a replay that
                            // schedules the wrong thread onto identical code continues in silence.
                            self.verify_thread(*rthread, pc)?;
                            // M47 mirror of record's fork refusal: recompute the constant, compare.
                            if let Some(e) = retrace_arch::fork_refusal_errno(num) {
                                if *ret != e || !*err || *ret1 != 0 || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "fork refusal mismatch: recorded ret {ret} ret1 {ret1} err {err} with {} write(s), \
                                         expected errno {e}, err, no writes", writes.len()) });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // M47 §3c: the madvise arm's mirror (symmetry rule 1). The zeros are
                            // recomputed from the same box state and applied; the recording carries
                            // none (R3), so a recorded write, return or error is a trace this build
                            // did not write.
                            if num == retrace_arch::SYS_MADVISE {
                                let zeros = match self.b.guest_madvise(args) {
                                    Ok(z) => z,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "madvise refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if *ret != 0 || *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "madvise recorded ret={ret:#x} ret1={ret1:#x} err={err} with {} write(s); \
                                         the model records 0, 0, false and none", writes.len()) });
                                }
                                self.b.apply_and_return(0, false, &zeros);
                                return self.finish_event();
                            }
                            // M52 §3c: the thread_selfid arm's mirror (symmetry rule 1): the same
                            // box method, its answer compared with the recording. It inherits the
                            // arm-top `verify_thread` and adds none.
                            if num == retrace_arch::SYS_THREAD_SELFID {
                                let id = self.b.guest_thread_selfid();
                                if id != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("thread_selfid mismatch: replay {id:#x} != recorded {ret:#x}") });
                                }
                                if *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "thread_selfid recorded ret1={ret1:#x} err={err} with {} write(s); the model \
                                         records 0, false and none", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M47 §3d: the __mac_syscall arm's mirror (symmetry rule 1). The
                            // classification is recomputed from guest memory. AMFI's answer is host
                            // data, so the recorded write is applied rather than recomputed, once its
                            // address is checked against the outFlags replay reads; Sandbox's errno
                            // is recomputed and compared.
                            if num == retrace_arch::SYS_MAC_SYSCALL {
                                let call = match self.b.guest_mac_syscall(args) {
                                    Ok(c) => c,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "__mac_syscall refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                let ok = *ret1 == 0 && match call {
                                    retrace_box::MacSyscall::AmfiDyldPolicy { out_ipa, .. } =>
                                        (!*err && *ret == 0 && writes.len() == 1 && writes[0].ipa == out_ipa
                                            && writes[0].bytes.len() == 8)
                                        || (*err && writes.is_empty()),
                                    retrace_box::MacSyscall::SandboxCheck { errno } => *err && *ret == errno && writes.is_empty(),
                                    retrace_box::MacSyscall::SandboxContainerPath { errno } => *err && *ret == errno && writes.is_empty(),
                                    c @ (retrace_box::MacSyscall::QuarantineGetinfoFd { .. }
                                        | retrace_box::MacSyscall::QuarantineSetinfoFd { .. }
                                        | retrace_box::MacSyscall::QuarantineAnswer { .. }) =>
                                        self.b.quarantine_recording_fits(c, *ret, *err, writes),
                                };
                                if !ok {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "__mac_syscall recorded ret={ret:#x} ret1={ret1:#x} err={err} with {} write(s) {:x?}; \
                                         replay classifies it as {call:?}",
                                        writes.len(), writes.iter().map(|r| (r.ipa, r.bytes.len())).collect::<Vec<_>>()) });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // M11 mirror of record's serviced-signal arms. Recompute the SAME table
                            // transition and the SAME writeback bytes, then byte-compare against
                            // the recording — that comparison IS the divergence check (symmetry
                            // rule 1), so an asymmetry surfaces as a Divergence rather than as
                            // silent corruption. The recorded writes are then applied by the
                            // existing apply_and_return path, exactly as for any other syscall: the
                            // mirror's job is to keep the TABLE in step and prove the bytes match,
                            // not to re-perform the write.
                            // M51 §3h (C3): a refused call changed no table on record, so its mirror changes
                            // none; the tail's check compares the refusal with the recording.
                            if num == retrace_arch::SYS_SIGACTION && self.b.prepare_forward_pointers(num, &args).is_ok() {
                                let new = if args[1] != 0 {
                                    Some(retrace_box::decode_act(&self.b.read_guest(args[1], 24)))
                                } else { None };
                                let old = match new {
                                    Some(a) => self.b.sigtable_mut().set_action(args[0], a),
                                    None => self.b.sigtable().action(args[0]),
                                };
                                if args[2] != 0 {
                                    let mine = retrace_box::encode_oldact(old).to_vec();
                                    let recorded = writes.iter().find(|r| r.ipa == args[2])
                                        .map(|r| r.bytes.clone()).unwrap_or_default();
                                    if mine != recorded {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "sigaction oldact mismatch at {:#x}: recomputed {mine:02x?} \
                                             != recorded {recorded:02x?}", args[2]) });
                                    }
                                }
                            }
                            if num == retrace_arch::SYS_SIGALTSTACK && self.b.prepare_forward_pointers(num, &args).is_ok() {
                                // Fast-follow: a real mirror of record's arm (`SYS_SIGALTSTACK` in
                                // `record_box`, above), on the model of the `sigaction` mirror just
                                // above this one. The table update stays guarded on `args[0]` —
                                // installing a new stack is the only thing that changes it — but
                                // the byte-compare belongs under its OWN guard, `args[1]`, so a pure
                                // query `sigaltstack(NULL, &old)` now enters this compare too instead
                                // of skipping it. `rthread` (not `current_thread()`) is the thread
                                // index, for identity with record — `verify_thread` above already
                                // proved the two agree, but taking the same value record took is
                                // what makes the identity structural rather than incidental.
                                let tid = *rthread as usize;
                                let new = if args[0] != 0 {
                                    Some(retrace_box::decode_stack(&self.b.read_guest(args[0], 24)))
                                } else { None };
                                // `old` comes from `set_altstack_of`'s RETURN value, exactly as
                                // record takes it — by the time a read-back would run, the update
                                // has already overwritten the table entry it would read.
                                let on_alt = self.b.on_altstack_of(tid);
                                let old = match new {
                                    Some(ss) => self.b.threads_mut().set_altstack_of(tid, Some(ss)),
                                    None => self.b.threads().altstack_of(tid),
                                };
                                if args[1] != 0 {
                                    let mine = retrace_box::encode_oldstack(retrace_box::oldstack_answer(old, on_alt)).to_vec();
                                    let recorded = writes.iter().find(|r| r.ipa == args[1])
                                        .map(|r| r.bytes.clone()).unwrap_or_default();
                                    if mine != recorded {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "sigaltstack oldstack mismatch at {:#x}: recomputed {mine:02x?} \
                                             != recorded {recorded:02x?}", args[1]) });
                                    }
                                }
                            }
                            // M16 Task 9, fix round 1: sigpending's mirror. Record's arm used to
                            // write a constant zero, so there was nothing to recompute and nothing
                            // to check; Task 9 made it write real per-thread state
                            // (`pending_of`), and symmetry rule 1 then applies with teeth —
                            // recompute the SAME value with the SAME call on the SAME thread and
                            // byte-compare it against the recording, because that comparison IS
                            // the divergence check. Without it a divergent pending set would be
                            // painted over with the recorded bytes and the run would continue;
                            // it would surface, if at all, only later and only if it changed what
                            // the next unmask materialised (which the `SignalDelivery` mirror does
                            // compare) — a landmark after the one that could have named it.
                            //
                            // This one stays a HOOK here, deliberately, while the mask mirror
                            // above was hoisted into its own arm. The hoist was forced by landmark
                            // arithmetic: an unmasking call appends TWO landmarks (the Syscall,
                            // then a materialised SignalDelivery) and this block ends in
                            // `finish_event()`, which consumes exactly ONE. `sigpending` appends
                            // exactly ONE landmark and materialises nothing, so the generic path
                            // finishes it correctly and an arm of its own would be structure
                            // copied for its own sake.
                            //
                            // Guarded on args[0] != 0 for the same reason record is: a NULL
                            // out-pointer means the guest asked for nothing, record wrote no
                            // region, and there is nothing to compare.
                            if num == retrace_arch::SYS_SIGPENDING && args[0] != 0 {
                                // The CALLING thread's set, exactly as record's arm takes it.
                                let cur = self.current_thread() as usize;
                                // M51 §3h: record writes the set only if `prepare_reply` passes, else it swallows
                                // the bad pointer (nothing written, ret 0); recompute the same.
                                let mine = if self.b.prepare_reply(args[0], 4) {
                                    self.b.threads().pending_of(cur).to_le_bytes().to_vec()
                                } else { Vec::new() };
                                let recorded = writes.iter().find(|r| r.ipa == args[0])
                                    .map(|r| r.bytes.clone()).unwrap_or_default();
                                if mine != recorded {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "sigpending set mismatch at {:#x}: recomputed {mine:02x?} \
                                         != recorded {recorded:02x?}", args[0]) });
                                }
                            }
                            // Learn the guest's task-port name (mirror of record) from the recorded −28 result.
                            if num == MACH_TASK_SELF && !*err { self.guest_task_port = Some(*ret); }
                            // Mirror console-slot write output — fd 1/2 and every `dup2` alias of them,
                            // until the guest `dup2`s or closes them away (the buffer is already
                            // filled by prior applied reads). Same predicate as record's arm — see
                            // `Box_::is_console_write`.
                            if let Some(stream) = self.b.console_write_stream(num, args[0]) {
                                // M51 §3h: the same check and read as record's console arm.
                                if let Some(bytes) = self.b.prepare_forward_pointers(num, &args).ok()
                                    .and_then(|()| self.b.present_read_span(args[1], args[2] as usize).ok())
                                    .and_then(|()| self.b.read_va_checked(args[1], args[2] as usize)) {
                                    self.console.write(stream, &bytes);
                                }
                            }
                            // mach_msg2: re-service (the mapping must exist on replay too), verify
                            // the recomputed reply byte-equals the recording (divergence landmark),
                            // then apply. Forwarded allowlist entries just apply recorded writes.
                            if num == MACH_MSG2 {
                                let m = machmsg::Msg2::unpack(&args);
                                let route = machmsg::route(&m, self.guest_task_port);
                                // M51 §3h: record's check, with the same arguments; its refusal is recorded.
                                if let Some(answer) = mach2_unreachable(&mut self.b, &m, &route) {
                                    if !refusal_recorded(*ret, *err, writes, answer, false) {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "mach_msg2's message buffer {:#x} is refused on replay, but the recording \
                                             answered ret={ret:#x} err={err} with {} write(s)", m.data, writes.len()) });
                                    }
                                    self.b.apply_and_return(*ret, *err, writes);
                                    return self.finish_event();
                                }
                                match route {
                                    machmsg::Route::ServiceVmMap => {
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let req = machmsg::decode_vm_map(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay vm_map decode: {e}") })?;
                                        // Same reservation/commit split as record (must reproduce the
                                        // identical returned address for the byte-equality check below).
                                        let placed = if req.cur_protection == 0 {
                                            self.b.guest_vm_reserve_masked(req.address, req.size, req.mask, req.flags as u64)
                                        } else {
                                            let exec = req.cur_protection as u64 & PROT_EXEC != 0;
                                            self.b.guest_vm_map_masked(req.address, req.size, req.mask, req.flags as u64, exec)
                                        };
                                        let (reply, shown) = match placed {
                                            Ok(ipa) => (machmsg::encode_vm_map_reply(m.reply_port, ipa), format!("{ipa:#x}")),
                                            Err(kr) => (machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32), format!("kr {kr}")),
                                        };
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: format!("mach_vm_map reply mismatch: replay ipa {shown}") });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceVmCopy => {
                                        // Mirror of record's arm: same decode, same Box_ call, then the
                                        // byte-equality of the reply that IS the oracle.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let (src, size, dst) = machmsg::decode_vm_copy(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay vm_copy decode: {e}") })?;
                                        let kr = self.b.guest_vm_copy(src, size, dst);
                                        let reply = machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32);
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: format!("mach_vm_copy reply mismatch: replay kr {kr}") });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceVmRealloc => {
                                        // Mirror of record's arm: same decode, same Box_ call, reply byte-compared.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let q = machmsg::decode_vm_realloc(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay vm_reallocate decode: {e}") })?;
                                        let r = self.b.guest_vm_reallocate(q.src, q.src_size, q.dst, q.dst_size, q.mask, q.flags as u64);
                                        let reply = match r {
                                            Ok(d) => machmsg::encode_vm_realloc_reply(m.reply_port, d),
                                            Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
                                        };
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: format!("mach_vm_reallocate reply mismatch: replay {r:?}") });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceVmRemap => {
                                        // Mirror of record's arm: same decode, same asserts, same
                                        // Box_ call, then the byte-equality that IS the oracle.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let req = machmsg::decode_vm_remap(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay vm_remap decode: {e}") })?;
                                        assert_eq!(req.copy, 0, "mach_vm_remap: copy=TRUE is unmodelled");
                                        assert_eq!(req.flags as u64 & VM_FLAGS_ANYWHERE, 0,
                                            "mach_vm_remap: VM_FLAGS_ANYWHERE is unmodelled");
                                        assert_eq!(Some(req.src_task as u64), self.guest_task_port,
                                            "mach_vm_remap: src_task {:#x} is not the guest's own task port", req.src_task);
                                        assert!(req.target + req.size <= req.src || req.src + req.size <= req.target,
                                            "mach_vm_remap: target {:#x}+{:#x} overlaps src {:#x} — unmodelled",
                                            req.target, req.size, req.src);
                                        let placed = self.b.guest_vm_remap_checked(req.target, req.size, req.src, req.flags as u64);
                                        let reply = match placed {
                                            Ok((target, cur, max)) => machmsg::encode_vm_remap_reply(m.reply_port, target, cur, max),
                                            Err(kr) => machmsg::encode_mig_error(m.msgh_id, m.reply_port, kr as i32),
                                        };
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: format!("mach_vm_remap reply mismatch: replay {placed:?}") });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceGetSpecialPort => {
                                        // One posture per modeled port (see the record arm):
                                        // - which == 4: the reply carries a REAL, nondeterministic
                                        //   minted port name (M2-xpcport, task_self posture). It is
                                        //   applied VERBATIM, because the name cannot be regenerated
                                        //   and a byte-compare would guarantee a divergence.
                                        // - which == 10: MACH_PORT_NULL, which is deterministic (M46
                                        //   Ruling T0-a). This is the STANDARD posture: recompute,
                                        //   byte-compare, then apply, as the 3410 arm does.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let which = machmsg::decode_get_special_port(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay get_special_port decode: {e}") })?;
                                        match which {
                                            machmsg::TASK_BOOTSTRAP_PORT => {}
                                            machmsg::TASK_DEBUG_CONTROL_PORT => {
                                                let reply = machmsg::encode_get_special_port_reply(m.reply_port, 0);
                                                if writes.len() != 1 || writes[0].bytes != reply {
                                                    return Err(Divergence { landmark: self.idx, pc,
                                                        detail: "task_get_special_port(TASK_DEBUG_CONTROL_PORT) reply mismatch".into() });
                                                }
                                            }
                                            other => panic!("only TASK_BOOTSTRAP_PORT (4) and TASK_DEBUG_CONTROL_PORT (10) \
                                                             are modeled; got which={other}"),
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceSetSpecialPort => {
                                        // Deterministic mig_reply_error reply (M2-setport) → STANDARD
                                        // symmetric posture: recompute and byte-compare against the
                                        // recording (the divergence oracle), then apply. (Contrast
                                        // ServiceGetSpecialPort, whose nondeterministic minted name forces
                                        // verbatim-apply — do NOT copy that here.)
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let which = machmsg::decode_set_special_port(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay set_special_port decode: {e}") })?;
                                        assert_eq!(which, machmsg::TASK_DEBUG_CONTROL_PORT,
                                            "only TASK_DEBUG_CONTROL_PORT (10) is modeled; got which={which}");
                                        let reply = machmsg::encode_mig_error(m.msgh_id, m.reply_port, machmsg::KERN_SUCCESS);
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: "task_set_special_port reply mismatch".into() });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServicePortsRegister => {
                                        // M47 §3e: deterministic mig_reply_error → the standard
                                        // symmetric posture, as ServiceSetSpecialPort above.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        machmsg::decode_ports_register(&buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay mach_ports_register decode: {e}") })?;
                                        let reply = machmsg::encode_mig_error(m.msgh_id, m.reply_port, machmsg::KERN_SUCCESS);
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: "mach_ports_register reply mismatch".into() });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceReclaimAlloc | machmsg::Route::ServiceReclaimFlush
                                    | machmsg::Route::ServiceReclaimResize => {
                                        // M59: mirror of record's arm: the same request read, the same
                                        // `reclaim_reply`, the reply byte-compared.
                                        let buf = self.b.read_guest(m.data, m.send_size as usize);
                                        let reply = reclaim_reply(&mut self.b, &m, &route, &buf).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay reclaim ring ({}): {e}", m.msgh_id) })?;
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: format!("reclaim ring ({}) reply mismatch", m.msgh_id) });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::StubMigReply(retcode) => {
                                        let reply = machmsg::encode_mig_error(m.msgh_id, m.reply_port,
                                                                              retcode);
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc,
                                                detail: "mach_msg2 stub reply mismatch".into() });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::RefuseMqSend => {
                                        // STANDARD symmetric posture (contrast ServiceGetSpecialPort,
                                        // whose nondeterministic minted name forces verbatim-apply):
                                        // both the return and the empty write set are CONSTANTS, so
                                        // replay recomputes them and compares — and that comparison
                                        // IS the divergence check. Note the refusal is deliberately
                                        // not keyed on `dest`, which is a nondeterministic port name
                                        // (measured 0x1103 / 0x1403 / 0x1503 across three runs).
                                        if *ret != machmsg::MACH_SEND_INVALID_DEST || *err
                                            || !writes.is_empty() {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "mach_msg2 message-queue refusal mismatch: recorded \
                                                 ret {ret:#x} err {err} with {} write(s)", writes.len()) });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::RefuseMqRecv => {
                                        // M38: standard symmetric posture, as RefuseMqSend.
                                        if *ret != machmsg::MACH_RCV_REFUSAL || *err || !writes.is_empty() {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "mach_msg2 message-queue receive refusal mismatch: recorded \
                                                 ret {ret:#x} err {err} with {} write(s)", writes.len()) });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::ServiceClockGetTime => {
                                        // M49 §3f S2: the standard symmetric posture, as 3410's: the
                                        // same check and the same Box_ call, the reply recomputed and
                                        // byte-compared, and a refusal reported as a divergence naming
                                        // the call, never a panic.
                                        let reading = machmsg::check_clock_get_time(&m)
                                            .and_then(|()| self.b.guest_clock_get_time(m.dest as u64));
                                        let (sec, nsec) = reading.map_err(|e| Divergence { landmark: self.idx, pc, detail: format!(
                                            "clock_get_time refused on replay, though the recording accepted it \
                                             — replay diverged before this landmark: {e}") })?;
                                        let reply = machmsg::encode_clock_get_time_reply(m.reply_port, sec, nsec);
                                        if writes.len() != 1 || writes[0].bytes != reply {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "clock_get_time reply mismatch: replay {sec}.{nsec:09} s") });
                                        }
                                        if *ret != machmsg::MACH_MSG_SUCCESS || *err {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "clock_get_time rc mismatch: replay {:#x} != recorded {ret:#x} (err {err})",
                                                machmsg::MACH_MSG_SUCCESS) });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                    }
                                    machmsg::Route::Forward(_) => {
                                        // The mirror of record's body guard, same function, same
                                        // bytes — read here out of replay's OWN re-executed guest
                                        // memory, so it doubles as a cheap deterministic check that
                                        // the request the guest built is the one it built on record.
                                        // Same predicate as record's arm -- see forward_body_is_checked.
                                        if machmsg::forward_body_is_checked(m.msgh_id) {
                                            let buf = self.b.read_guest(m.data, m.send_size as usize);
                                            machmsg::check_forward_body(m.msgh_id, &buf).map_err(|e| Divergence {
                                                landmark: self.idx, pc, detail: format!("replay forward guard: {e}") })?;
                                        }
                                        // M49 Ruling T5-I2: the record arm's destroy guard, the same
                                        // call before the reply lands.
                                        semaphore_destroy_guard(&self.b, &m).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!(
                                                "semaphore_destroy refused on replay, though the recording accepted it \
                                                 — replay diverged before this landmark: {e}") })?;
                                        // M49 §3f S2: the record arm's clock-port learning, the same
                                        // two calls around the reply landing.
                                        let clock_id = clock_service_request(&self.b, &m).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay host_get_clock_service decode: {e}") })?;
                                        let sem_req = semaphore_request(&self.b, &m).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!("replay semaphore RPC decode: {e}") })?;
                                        self.b.apply_and_return(*ret, *err, writes);
                                        learn_clock_service(&mut self.b, &m, clock_id, *ret, *err);
                                        learn_semaphore(&mut self.b, &m, sem_req, *ret, *err).map_err(|e| Divergence {
                                            landmark: self.idx, pc, detail: format!(
                                                "semaphore RPC refused on replay, though the recording accepted it \
                                                 — replay diverged before this landmark: {e}") })?;
                                    }
                                    machmsg::Route::Unsupported(why) => {
                                        return Err(Divergence { landmark: self.idx, pc,
                                            detail: format!("unsupported mach_msg2 on replay: {why}") });
                                    }
                                }
                                return self.finish_event();
                            }
                            // mmap: recreate the mapping deterministically (the guest reproduces its own
                            // stores by re-execution). The IPA must match the recording exactly.
                            if num == retrace_arch::SYS_MMAP && args[3] & MAP_ANON != 0 {
                                // A rejected MAP_FIXED address is recomputed here, not replayed
                                // blindly: `fixed_fits` is a pure function of the request and the
                                // fixed IPA geometry, so replay must reach the SAME verdict. The
                                // (ret, err) comparison below is that divergence check.
                                let (ipa, failed) = match self.b.guest_mmap(args[0], args[1], args[2], args[3]) {
                                    Ok(ipa) => (ipa, false),
                                    Err(errno) => (errno, true),
                                };
                                if (ipa, failed) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("mmap mismatch: replay (ret {ipa:#x}, err {failed}) != recorded (ret {ret:#x}, err {err})") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // file-backed mmap (Task 8): anon-alloc + address identically (no file
                            // access), verify the recreated IPA equals the recorded ret (this is what
                            // makes MAP_FIXED correct on replay), then stage the recorded bytes.
                            if num == retrace_arch::SYS_MMAP {
                                let (ipa, failed) = match self.b.guest_mmap_replay(args[0], args[1], args[2], args[3]) {
                                    Ok(ipa) => (ipa, false),
                                    Err(errno) => (errno, true),
                                };
                                if (ipa, failed) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("mmap_file mismatch: replay (ret {ipa:#x}, err {failed}) != recorded (ret {ret:#x}, err {err})") });
                                }
                                // Same exec promotion as record: the guest executes the mmap'd code on
                                // replay too (replay runs the guest, only faking syscall results), so the
                                // exec pages must exist here as well — before the recorded bytes are staged.
                                // Nothing was mapped on the rejected path, so nothing to promote.
                                if !failed && args[2] & 0x4 != 0 { self.b.set_region_exec(ipa, args[1]); }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // mach_vm_allocate / mach_vm_map: recreate the guest allocation
                            // deterministically (so the memory exists in stage-2 for the guest to use),
                            // then apply the recorded IPA write + KERN_SUCCESS. The recomputed IPA must
                            // equal what was recorded (bump allocator is deterministic).
                            if num == MACH_VM_ALLOCATE || num == MACH_VM_MAP {
                                let (addr_ptr, size, mask, flags, prot) = vm_map_args(num, &args);
                                let exec = prot & PROT_EXEC != 0;
                                // M51 §3h: record's check, with the same arguments; its refusal is recorded.
                                let Some(hint) = self.b.read_va_checked(addr_ptr, 8).filter(|_| self.b.prepare_reply(addr_ptr, 8)) else {
                                    if !refusal_recorded(*ret, *err, writes, machmsg::KERN_MEMORY_ERROR, false) {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "mach_vm_allocate's address pointer {addr_ptr:#x} is refused on replay, but the \
                                             recording answered ret={ret:#x} with {} write(s)", writes.len()) });
                                    }
                                    self.b.apply_and_return(*ret, *err, writes);
                                    return self.finish_event();
                                };
                                let req = u64::from_le_bytes(hint.try_into().unwrap()); // hint (honored when free)
                                // Same reservation/commit split as record (cur_protection == 0 =>
                                // reserve, else eagerly back); must reproduce the identical returned IPA
                                // for the byte-equality check below.
                                let placed = if prot == 0 {
                                    self.b.guest_vm_reserve_masked(req, size, mask, flags)
                                } else {
                                    self.b.guest_vm_map_masked(req, size, mask, flags, exec)
                                };
                                // M52 §3b: record's refusal, recomputed; the recording must carry the same kr.
                                let ipa = match placed {
                                    Ok(ipa) => ipa,
                                    Err(kr) => {
                                        if !refusal_recorded(*ret, *err, writes, kr, false) {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "mach_vm_map is refused on replay with kr {kr}, but the recording \
                                                 answered ret={ret:#x} err={err} with {} write(s)", writes.len()) });
                                        }
                                        self.b.apply_and_return(*ret, *err, writes);
                                        return self.finish_event();
                                    }
                                };
                                let recorded_ipa = writes.first()
                                    .map(|w| u64::from_le_bytes(w.bytes[..8].try_into().unwrap())).unwrap_or(ipa);
                                if ipa != recorded_ipa {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("mach_vm_map ipa mismatch: replay {ipa:#x} != recorded {recorded_ipa:#x}") });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            if num == MACH_VM_DEALLOCATE {
                                self.b.guest_munmap(args[1], args[2]);
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M13: the record arm's mirror. Same call, same args, so the protection
                            // state the replay guest runs against is recomputed rather than
                            // recorded (symmetry rule 1) — without this the replay guest survives
                            // the store the recording died on.
                            if num == MACH_VM_PROTECT {
                                self.b.guest_mprotect(args[1], args[2], args[4]);
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M18 t5: the record arm's mirror (symmetry rule 1). Same method, same
                            // args, so both sides capture the identical three addresses and compute
                            // the identical return. The byte-compare below is the divergence check;
                            // it is vacuous while the return is a constant and becomes the oracle
                            // the moment it is not — the same shape as bsdthread_create's mirror.
                            if num == retrace_arch::SYS_BSDTHREAD_REGISTER {
                                let rc = self.b.guest_bsdthread_register(args);
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("bsdthread_register rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M18 Stage 2a: the record arms' mirrors (symmetry rule 1). Same
                            // method, same args, so both sides compute the identical return; the
                            // byte-compare below is the divergence check. Placed HERE, with the
                            // other `if num ==` mirrors, deliberately: this arm already called
                            // `verify_thread` at the top of the arm, before the whole chain, so these
                            // inherit the thread oracle and must NOT add their own. See the spec's
                            // "Stage 2, split by what is measured" for the measurement behind that.
                            if num == retrace_arch::SYS_WORKQ_OPEN {
                                let rc = self.b.guest_workq_open(args);
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("workq_open rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            if num == retrace_arch::SYS_WORKQ_KERNRETURN {
                                // M46 §3g: a refusal here is reachable only after an earlier silent
                                // divergence (record accepted this call), so it is reported as one
                                // rather than panicking (M45 F-2).
                                let rc = match self.b.try_workq_kernreturn(args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "workq_kernreturn refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("workq_kernreturn rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                if *ret1 != 0 {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("workq_kernreturn recorded ret1={ret1:#x}; the emulation records 0") });
                                }
                                // Record fixes `err: false, writes: []` (its only arm appends on
                                // `Ok` alone, and the generic forward arm asserts this number never
                                // reaches it), so refuse a recording carrying either, as the
                                // kevent_qos mirror below does.
                                if *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("workq_kernreturn recorded err={err} with {} writes; the emulation records neither", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M45: the record arm's mirror (symmetry rule 1), placed with the workq
                            // mirrors so it inherits the arm-top `verify_thread` and adds none of its
                            // own. While the return is a constant this compare is vacuous on an
                            // honest trace; kqinit_e2e's rewritten-return test is what makes it
                            // observable.
                            if num == retrace_arch::SYS_KEVENT_QOS {
                                let rc = match self.b.guest_kevent_qos(args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent_qos refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("kevent_qos rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                // M46 §3g: M45 owed this compare. Record fixes ret1 at 0.
                                if *ret1 != 0 {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("kevent_qos recorded ret1={ret1:#x}; the emulation records 0") });
                                }
                                // Record fixes `err: false, writes: []`, so a recording carrying
                                // either is not one this arm produced: refuse it rather than feed
                                // the guest an error or apply writes the emulation never made (the
                                // M38 exec-refusal mirror's `(ret, err, writes)` stance).
                                if *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("kevent_qos recorded err={err} with {} writes; the emulation records neither", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M53 §3c: the iovec arm's mirror (symmetry rule 1): the same box method with the
                            // same arguments, so the same pages are made present and the same answer is
                            // recomputed. It inherits the arm-top `verify_thread` and adds none. A console
                            // writev prints again and its answer is compared; an answer given before any
                            // forward is compared with the recording; a forwarded call falls through to the
                            // generic tail, which applies the recorded writes and return and moves a pipe's
                            // count. A refusal is a divergence naming the call, never a panic.
                            if retrace_arch::is_iovec(num) {
                                // M55 §3g: record's pre-forward wall check; no recording holds a call it refused.
                                if let Err(m) = self.b.would_block(num, args) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{} would block on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}", retrace_arch::syscall_display(num)) });
                                }
                                match self.b.iovec_prepare(num, args) {
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}",
                                        retrace_arch::syscall_display(num)) }),
                                    Ok(retrace_box::IovPrep::Answer(e)) => {
                                        if *ret1 != 0 || !refusal_recorded(*ret, *err, writes, e, true) {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "{} answers errno {e} before any forward, but the recording has \
                                                 ret={ret:#x} err={err} with {} write(s)",
                                                retrace_arch::syscall_display(num), writes.len()) });
                                        }
                                    }
                                    Ok(retrace_box::IovPrep::Console { stream, bytes, ret: r, err: e }) => {
                                        if (r, e) != (*ret, *err) || *ret1 != 0 || !writes.is_empty() {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "{} to a console: replay answers {r:#x} (err={e}), the recording has \
                                                 ret={ret:#x} err={err} with {} write(s)",
                                                retrace_arch::syscall_display(num), writes.len()) });
                                        }
                                        self.console.write(stream, &bytes);
                                    }
                                    Ok(retrace_box::IovPrep::Forward { .. }) => {}
                                }
                            }
                            // M48 §3c: the record arm's mirror (symmetry rule 1): the same method
                            // with the same arguments, beside M45's so it inherits the arm-top
                            // `verify_thread` and adds none of its own. The model is a function of
                            // guest memory, the guest clock and box state, so the recomputed answer
                            // must equal the recording's. A refusal here is a divergence, never a
                            // panic: replay reaches one only after an earlier silent divergence
                            // (Review Focus 5).
                            if num == retrace_arch::SYS_KEVENT {
                                // M66: the host's events the recording noted are what the call is handed (the same method, the
                                // recording's answer in place of the host's). A note that is not a `Kevents` one is not one record writes
                                // on this call.
                                let recorded: Option<Vec<retrace_trace::HostKevent>> = match net {
                                    Some(NetNote::Kevents { events }) => Some(events.clone()),
                                    None => None,
                                    Some(other) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent recorded with the note {other:?}, which is not one this call makes") }),
                                };
                                let (rc, e, note) = match self.b.guest_kevent(args, HostEvents::Recorded(recorded.clone().unwrap_or_default())) {
                                    Ok(r) => r,
                                    // The recording's note does not fit this call: it is the recording that is wrong, not a refusal of a call it accepted.
                                    Err(m) if m.starts_with(retrace_box::POLL_NOTE_MISFIT) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent: the recording's note does not fit this call, so replay cannot take the host's events from it: {}",
                                        &m[retrace_box::POLL_NOTE_MISFIT.len()..]) }),
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if (rc, e) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent rc mismatch: replay {rc:#x} (err={e}) != recorded {ret:#x} (err={err})") });
                                }
                                // Whether the kqueue holds a mirrored knote is the model's, so the note is there on both sides or neither.
                                if note != recorded {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent note mismatch: replay {note:?} != recorded {recorded:?}") });
                                }
                                // Record fixes `ret1: 0, writes: []`. A recording carrying either is
                                // not one this arm produced (M45's stance).
                                if *ret1 != 0 || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "kevent recorded ret1={ret1:#x} with {} writes; the model records neither", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M53 §3f: the timer calls' mirror (symmetry rule 1): the same method with the same
                            // arguments as the record arm; the old or current value is recomputed and written
                            // by the box. A refusal is a divergence, never a panic.
                            if num == retrace_arch::SYS_SETITIMER || num == retrace_arch::SYS_GETITIMER {
                                let name = retrace_arch::syscall_display(num);
                                let (rc, e) = match if num == retrace_arch::SYS_SETITIMER { self.b.guest_setitimer(args) }
                                                     else { self.b.guest_getitimer(args) } {
                                    Ok(r) => r,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if (rc, e) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} rc mismatch: replay {rc:#x} (err={e}) != recorded {ret:#x} (err={err})") });
                                }
                                if *ret1 != 0 || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} recorded ret1={ret1:#x} with {} writes; the model records neither", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M53 §3f: sigsuspend's mirror: the same two calls in the same order as the
                            // record arm. A pending signal the new mask lets through consumes TWO landmarks
                            // (the call, returning EINTR, then the handler's delivery), as the sigprocmask
                            // unmask does; otherwise one, the block.
                            if num == retrace_arch::SYS_SIGSUSPEND || num == retrace_arch::SYS_SIGSUSPEND_NOCANCEL {
                                let (rret, rerr, rret1, nwrites) = (*ret, *err, *ret1, writes.len());
                                if let Err(m) = self.b.guest_sigsuspend(args) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "sigsuspend refused on replay, though the recording accepted it: {m}") });
                                }
                                let cur = self.current_thread() as usize;
                                let (want_ret, want_err) = (rret, rerr);
                                if rret1 != 0 || nwrites != 0 {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "sigsuspend recorded ret1={rret1:#x} with {nwrites} writes; the model records neither") });
                                }
                                return match take_pending_delivery(&mut self.b, cur) {
                                    Some((psig, _handler)) => {
                                        if (want_ret, want_err) != (retrace_arch::EINTR, true) {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "sigsuspend returned at once on replay (a signal was pending), but the \
                                                 recording answered {want_ret:#x} (err={want_err})") });
                                        }
                                        self.consume_landmark();
                                        self.b.complete_syscall_before_delivery(retrace_arch::EINTR, true);
                                        self.mirror_delivery(cur, psig, retrace_arch::SI_USER, 0, 0, 0, pc)
                                    }
                                    None => {
                                        if (want_ret, want_err) != (0, false) {
                                            return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                                "sigsuspend blocks on replay, but the recording answered {want_ret:#x} \
                                                 (err={want_err}), a return at once") });
                                        }
                                        self.b.sigsuspend_block();
                                        self.b.set_x0_err_and_return(0, false);
                                        self.finish_event()
                                    }
                                };
                            }
                            // M53 §3e: the poll family's mirror (symmetry rule 1): the same method with the
                            // same arguments as the record arm, beside kevent's, so it inherits the arm-top
                            // `verify_thread` and adds none. A refusal is a divergence, never a panic.
                            if retrace_arch::is_poll_family(num) {
                                let name = retrace_arch::syscall_display(num);
                                // M63 §6b: the record arm's external set (same box state, same decision): the
                                // recorded answer is applied and no host poll is made.
                                match self.b.poll_is_external(num, &args) {
                                    Ok(true) => {
                                        self.b.apply_and_return(*ret, *err, writes);
                                        return self.finish_event();
                                    }
                                    Ok(false) => {}
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                }
                                // M66: the host's answer the recording noted is what the call is handed (the same method, the recording's
                                // answer in place of the host's). A note that is not a `Polled` one is not one record writes on this call.
                                let recorded: Option<Vec<(u64, i16)>> = match net {
                                    Some(NetNote::Polled { revents }) => Some(revents.clone()),
                                    None => None,
                                    Some(other) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} recorded with the note {other:?}, which is not one this call makes") }),
                                };
                                let (rc, e, note) = match self.b.guest_poll(num, args, HostRevents::Recorded(recorded.clone().unwrap_or_default())) {
                                    Ok(r) => r,
                                    // The recording's note does not fit this call: it is the recording that is wrong, not a refusal of a call it accepted.
                                    Err(m) if m.starts_with(retrace_box::POLL_NOTE_MISFIT) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name}: the recording's note does not fit this call, so replay cannot take the host's answer from it: {}",
                                        &m[retrace_box::POLL_NOTE_MISFIT.len()..]) }),
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if (rc, e) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} rc mismatch: replay {rc:#x} (err={e}) != recorded {ret:#x} (err={err})") });
                                }
                                // Whether the set holds a descriptor the host answers is the model's, so the note is there on both sides or neither.
                                if note != recorded {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} note mismatch: replay {note:?} != recorded {recorded:?}") });
                                }
                                if *ret1 != 0 || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{name} recorded ret1={ret1:#x} with {} writes; the model records neither", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M48 §3e: the psynch arm's mirror (symmetry rule 1), in the M45
                            // kevent_qos mirror's shape: the same call with the same arguments, the
                            // word compared, and a refusal reported as a divergence naming the call,
                            // never a panic (Review Focus 5). It inherits the arm-top
                            // `verify_thread` and adds none (§11a item 1).
                            if retrace_arch::is_psynch(num) {
                                let call = retrace_box::psynch::call_name(num);
                                let rc = match self.b.guest_psynch(num, args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{call} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("{call} rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                // Record fixes `ret1: 0, err: false, writes: []`, so a recording
                                // carrying any other is not one this arm produced.
                                if *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{call} recorded ret1={ret1:#x} err={err} with {} write(s); the emulation \
                                         records 0, false and none", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M49 §3f S3: the `__semwait_signal` arm's mirror (symmetry rule 1), in the
                            // psynch mirror's shape: the same call with the same arguments, the return
                            // compared, and a refusal reported as a divergence naming the call, never a
                            // panic. It inherits the arm-top `verify_thread` and adds none.
                            if retrace_arch::is_semwait(num) {
                                let call = retrace_box::sleep::call_name(num);
                                let rc = match self.b.guest_semwait_signal(num, args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{call} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("{call} rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                if *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{call} recorded ret1={ret1:#x} err={err} with {} write(s); the emulation \
                                         records 0, false and none", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M14 Task 7: the record arm's mirror (symmetry rule 1). Record and
                            // replay must call `guest_bsdthread_create` with IDENTICAL args so both
                            // build an identical thread table — omit this and replay runs a
                            // one-thread table against a two-thread recording, surfacing as a
                            // divergence at the child's first syscall rather than as a clean error.
                            if num == retrace_arch::SYS_BSDTHREAD_CREATE {
                                let rc = self.b.guest_bsdthread_create(args);
                                // Same divergence-check shape as the mach_vm_map arm above: bind the
                                // recomputed return and byte-compare it against the recording rather
                                // than discarding it. Vacuous today (guest_bsdthread_create always
                                // returns 0), but silently wrong the moment the emulator's return
                                // becomes conditional — that comparison, not the constant, IS the
                                // oracle (symmetry rule 1).
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("bsdthread_create rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M14 Task 8: the record arm's mirror (symmetry rule 1). `rc` is bound
                            // and compared against the recorded `ret` (fix round 1, I-2) — the
                            // same divergence-check shape as `bsdthread_create`'s mirror above;
                            // vacuous today (guest_bsdthread_terminate always returns 0) but is
                            // the oracle itself the moment that changes.
                            if num == retrace_arch::SYS_BSDTHREAD_TERMINATE {
                                let rc = self.b.guest_bsdthread_terminate(args);
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("bsdthread_terminate rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                // M14 Task 9: same posture as record's mirror, and the same
                                // deliberate ABSENCE — no `set_x0_err_and_return`. The thread is
                                // `Exited`, so it is rescheduled instead of resumed: record's
                                // `Box_::run()` does that on its next entry, but replay reaches
                                // this arm through `finish_event` below (M41 §3a), which settles it
                                // right here — both below the trace, record and replay identically.
                                return self.finish_event();
                            }
                            // M14 Task 8: the record arm's mirror (symmetry rule 1). Record and
                            // replay must call `guest_ulock_wait` with IDENTICAL args so both
                            // land the SAME thread in the SAME state (Runnable vs Blocked) —
                            // omit this and a replay guest schedules differently from the
                            // recording the moment Task 9 wires the scheduler in.
                            //
                            // Fix round 1, I-2: `rc` is now the raw signed x0 word (`ULF_NO_ERRNO`
                            // returns `-errno` with carry clear — see `Box_::guest_ulock_wait`),
                            // so replay's recomputed `err` is the CONSTANT `false` record's arm
                            // writes. It is still bound and compared rather than skipped: a
                            // recorded `err: true` on this syscall could only come from a trace
                            // some other build wrote, and that is a divergence, not something to
                            // pass silently into `set_x0_err_and_return`. The `rc` half is the
                            // live oracle — it distinguishes the EFAULT return from the normal one.
                            if num == retrace_arch::SYS_ULOCK_WAIT {
                                let (rc, rerr) = (self.b.guest_ulock_wait(args), false);
                                if rc != *ret || rerr != *err {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "ulock_wait mismatch: replay ({rc:#x},{rerr}) != recorded ({ret:#x},{err})") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M14 Task 9: the record arm's mirror (symmetry rule 1). Record and
                            // replay must call `guest_ulock_wake` with IDENTICAL args so both wake
                            // the SAME set of threads — omit this and replay leaves the joiner
                            // blocked, `pick_next()` returns None, and a run that recorded cleanly
                            // deadlocks on replay. The rc byte-compare is vacuous today
                            // (guest_ulock_wake always returns 0, which is what the guest's own
                            // `__pthread_joiner_wake` accepts) but IS the oracle the moment that
                            // becomes conditional.
                            //
                            // Fix round 1, M-1: `err` is compared too, not just `rc` — the same
                            // shape as the 515 mirror above, and for the same reason. Record's arm
                            // hardcodes `err: false` (`guest_ulock_wake` has no failure path; if it
                            // grows one it must answer `-errno` with carry clear, since its
                            // measured operation word also carries `ULF_NO_ERRNO`), so replay
                            // recomputes that constant and checks it. The neighbouring comment
                            // argues the byte-compare "IS the oracle the moment that becomes
                            // conditional" — leaving `err` out would have made that false for half
                            // the pair.
                            if num == retrace_arch::SYS_ULOCK_WAKE {
                                let ((rc, woken), rerr) = (self.b.guest_ulock_wake(args), false);
                                if rc != *ret || rerr != *err {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "ulock_wake mismatch: replay ({rc:#x},{rerr}) != recorded ({ret:#x},{err})") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                // M17: record's wake arm materialises a signal pended on a thread
                                // it just woke, appending a SECOND landmark. This side must consume
                                // both — `finish_event` takes one, `mirror_delivery` takes the
                                // other — exactly as the mask arm at :1478-1501 does. Getting this
                                // wrong does not corrupt anything quietly: the delivery landmark
                                // would be met by the next unrelated stop and reported as "expected
                                // recorded syscall, got SignalDelivery" at some landmark past the
                                // wake.
                                //
                                // The same `Box_` calls with the same arguments as record, in the
                                // same order, so which signal materialises on which thread is
                                // identical by construction rather than by two matches agreeing.
                                let deliver_to: Vec<usize> = woken.iter().copied()
                                    .filter(|&t| self.b.threads().peek_deliverable(t).is_some())
                                    .collect();
                                // M17 fix round 5: BOTH bounds here PANIC on replay rather than
                                // returning a named `Divergence`, which is what the neighbouring
                                // impossible-ish condition does (`check_deliverable`, in
                                // `mirror_delivery`). The difference is deliberate: both of these
                                // are recomputed entirely from live state that no recorded field
                                // steers, and record asserts the same two bounds first, so no
                                // recordable trace can reach either — firing one means retrace's own
                                // model is wrong, not that this replay diverged from its recording.
                                assert!(deliver_to.len() <= 1,
                                    "one wake made {} threads deliverable at once ({deliver_to:?}) \
                                     — record asserts the same bound; see its arm",
                                    deliver_to.len());
                                return match deliver_to.first() {
                                    Some(&wtid) => {
                                        // The second bound, and record's mirror: at most ONE signal
                                        // materialises per wake. Checked OUTSIDE the `Some`/`None`
                                        // match below, because the `None` (`Ign`) case swallows a
                                        // leftover just as silently — record's arm carries the full
                                        // reasoning. Same check, same message, same position in the
                                        // call sequence as record's, which is symmetry rule 1: the
                                        // two sides cannot drift on what they consume per wake.
                                        let taken = take_pending_delivery(&mut self.b, wtid);
                                        let second = self.b.threads().peek_deliverable(wtid);
                                        assert!(second.is_none(),
                                            "woken thread {wtid} still has deliverable signal \
                                             {second:?} after this wake materialised one: M17 \
                                             materialises at most ONE signal per wake, so the \
                                             second is silently swallowed — the thread is Runnable \
                                             now, and assert_no_stranded_signals scans Blocked \
                                             threads only. Queueing at a wake is deliberately \
                                             unmodelled because no guest in the tree measures it; \
                                             measure one before modelling it.");
                                        match taken {
                                            Some((psig, _handler)) => {
                                                // The SAME Box_ calls record makes, in the SAME
                                                // order, with the SAME arguments — that identity IS
                                                // symmetry rule 1 holding by construction rather
                                                // than by two matches happening to agree.
                                                //
                                                // `complete_saved_syscall_before_delivery` IS
                                                // called and `complete_syscall_before_delivery` is
                                                // NOT, for the reason record's arm spells out at
                                                // length: the live vCPU here is the WAKER, so the
                                                // live version would correct the wrong thread's
                                                // PSTATE — while the receiver's own saved SPSR was
                                                // measured (0x60000000, C set,
                                                // `crates/retrace/tests/blockedctx.rs`) to disagree
                                                // with the completed x0 beside it. Omit this call
                                                // and replay's frame bytes differ from record's,
                                                // which surfaces as a divergence in
                                                // `mirror_delivery`'s byte-compare rather than as
                                                // silent corruption.
                                                self.b.complete_saved_syscall_before_delivery(wtid, false);
                                                // Consume the Syscall landmark by hand;
                                                // mirror_delivery takes the SignalDelivery.
                                                self.consume_landmark();
                                                self.mirror_delivery(wtid, psig, retrace_arch::SI_USER,
                                                                     0, 0, 0, pc)
                                            }
                                            None => self.finish_event(),
                                        }
                                    }
                                    None => self.finish_event(),
                                };
                            }
                            // M18 Stage 2b: the record arms' mirrors (symmetry rule 1). Both call
                            // the SAME `Box_` method with IDENTICAL args, so both sides move the
                            // thread table identically — that identity is what makes the rule hold
                            // by construction rather than by two matches happening to agree, and the
                            // recorded `(num, args)` byte-compare at the top of this arm IS the
                            // divergence check. Omit the wait mirror and replay leaves main Runnable
                            // against a recording in which it blocked; omit the signal mirror and
                            // replay leaves main blocked, `pick_next` returns None, and a run that
                            // recorded cleanly deadlocks — the same failure the ulock pair's mirrors
                            // just above describe.
                            //
                            // NO `verify_thread` of their own, for the reason the Stage 2a mirrors
                            // above state: this arm already called it, before the whole `if num ==`
                            // chain, so every mirror in the chain inherits the thread oracle. A
                            // second call would re-ask an identical question about an identical
                            // landmark — neither `guest_sem_wait` nor `guest_sem_signal` switches
                            // the vCPU (the switch happens below the trace: on record's next
                            // `Box_::run()`, on replay in `finish_event`, M41 §3a — neither has run
                            // yet at this point in the arm), so `current_thread()` is unchanged
                            // across both.
                            if num == retrace_arch::MACH_SEMAPHORE_WAIT {
                                let (rc, rerr) = (self.b.guest_sem_wait(args), false);
                                // `err` is bound and compared, not skipped — the same shape as the
                                // `SYS_ULOCK_WAIT` mirror above and for its reason: record's arm
                                // hardcodes `false`, so a recorded `err: true` here could only come
                                // from a trace some other build wrote, which is a divergence rather
                                // than something to pass silently into `set_x0_err_and_return`.
                                if rc != *ret || rerr != *err {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "sem_wait mismatch: replay ({rc:#x},{rerr}) != recorded ({ret:#x},{err})") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M52 §3d: the -38 record arm's mirror, in the psynch mirror's shape: the
                            // same call with the same arguments, the return compared, a refusal a
                            // divergence naming the call. It inherits the arm-top `verify_thread`.
                            if num == retrace_arch::MACH_SEMAPHORE_TIMEDWAIT {
                                let rc = match self.b.guest_sem_timedwait(args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "semaphore_timedwait_trap refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!("semaphore_timedwait_trap rc mismatch: replay {rc:#x} != recorded {ret:#x}") });
                                }
                                if *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "semaphore_timedwait_trap recorded ret1={ret1:#x} err={err} with {} write(s); the emulation \
                                         records 0, false and none", writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M52 §3e: the yield arm's mirror, in the -38 mirror's shape. It inherits the
                            // arm-top `verify_thread`.
                            if num == retrace_arch::MACH_SWTCH_PRI || num == retrace_arch::MACH_THREAD_SWITCH {
                                let rc = match self.b.guest_yield(num, args) {
                                    Ok(rc) => rc,
                                    Err(m) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}",
                                        retrace_arch::syscall_display(num)) }),
                                };
                                if rc != *ret {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{} rc mismatch: replay {rc:#x} != recorded {ret:#x}",
                                        retrace_arch::syscall_display(num)) });
                                }
                                if *ret1 != 0 || *err || !writes.is_empty() {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "{} recorded ret1={ret1:#x} err={err} with {} write(s); the emulation records 0, false and none",
                                        retrace_arch::syscall_display(num), writes.len()) });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // M59: mirror of record's -63 arm: the same Box_ call, its answer and writes compared.
                            if num == retrace_arch::MACH_VM_RECLAIM_ACCOUNTING {
                                let (rc, mine) = self.b.guest_reclaim_accounting(args[1], args[2]);
                                if rc != *ret || *ret1 != 0 || *err || mine != *writes {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "reclaim accounting (mach trap -63) mismatch: replay rc {rc:#x} with {} write(s), \
                                         recorded {ret:#x} with {}", mine.len(), writes.len()) });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            if num == retrace_arch::MACH_SEMAPHORE_SIGNAL {
                                let ((rc, woken), rerr) = (self.b.guest_sem_signal(args), false);
                                if rc != *ret || rerr != *err {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "sem_signal mismatch: replay ({rc:#x},{rerr}) != recorded ({ret:#x},{err})") });
                                }
                                self.b.set_x0_err_and_return(*ret, *err);
                                // Record's arm ASSERTS on `woken` rather than materialising a
                                // pended signal, and this side makes the IDENTICAL choice with the
                                // identical check after the identical call sequence. The two sides
                                // must agree on what happens to `woken` or replay diverges from
                                // record on a path the byte-compare cannot see: neither side appends
                                // a second landmark either way, so nothing in the trace would show
                                // the disagreement.
                                //
                                // PANICS rather than returning a named `Divergence`, for the reason
                                // the `SYS_ULOCK_WAKE` mirror's own two bounds do: it is recomputed
                                // entirely from live state that no recorded field steers, and record
                                // asserts the same bound first, so no recordable trace can reach it.
                                // Firing it means retrace's own model is wrong, not that this replay
                                // diverged from its recording.
                                let deliverable: Vec<usize> = woken.iter().copied()
                                    .filter(|&t| self.b.threads().peek_deliverable(t).is_some())
                                    .collect();
                                assert!(deliverable.is_empty(),
                                    "semaphore signal woke thread(s) {deliverable:?} carrying a \
                                     pending deliverable signal — record asserts the same bound \
                                     first; see its arm for why M18 Stage 2b refuses this by value \
                                     rather than modelling it on unmeasured saved state");
                                return self.finish_event();
                            }
                            // shared_region_check_np (#294): install the demand-pager on replay too
                            // (record installed it here), so cache faults regenerate identical pages, then
                            // apply the recorded base write via the generic path.
                            if num == retrace_arch::SYS_SHARED_REGION_CHECK_NP {
                                self.b.install_cache_pager();
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // shared_region_map_and_slide_2_np (#536): install the demand-pager on
                            // replay too (record installed it here), so cache faults regenerate identical
                            // pages.
                            if num == retrace_arch::SYS_SHARED_REGION_MAP_AND_SLIDE_2_NP {
                                self.b.install_cache_pager();
                                self.b.set_x0_err_and_return(*ret, *err);
                                return self.finish_event();
                            }
                            // munmap/mprotect (debt #2): honor them for real on replay too, so a later
                            // mmap in the trace can reuse the address exactly like it did on record.
                            if num == retrace_arch::SYS_MUNMAP {
                                self.b.guest_munmap(args[0], args[1]);
                                self.b.set_x0_err_and_return(0, false);
                                return self.finish_event();
                            }
                            if num == retrace_arch::SYS_MPROTECT {
                                self.b.guest_mprotect(args[0], args[1], args[2]);
                                self.b.set_x0_err_and_return(0, false);
                                return self.finish_event();
                            }
                            // sysctl(KERN_USRSTACK64) mirror: recompute the SAME reply from the box's
                            // own stack geometry and byte-compare it against the recording — that
                            // comparison IS the divergence check (symmetry rule 1). The geometry is
                            // re-derived by restore() from the snapshot, so a static trace recomputes
                            // the static answer and a dynamic one the dynamic answer.
                            if num == retrace_arch::SYS_SYSCTL && is_usrstack64_mib(&self.b, args) {
                                let recomputed = self.b.usrstack64_reply(args);
                                // M51 §3h: record's check on the same regions; its refusal is recorded.
                                if !reply_reachable(&mut self.b, &recomputed) {
                                    if !refusal_recorded(*ret, *err, writes, retrace_arch::EFAULT, true) {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "sysctl usrstack64's reply is refused on replay, but the recording answered \
                                             ret={ret:#x} err={err} with {} write(s)", writes.len()) });
                                    }
                                    self.b.apply_and_return(*ret, *err, writes);
                                    return self.finish_event();
                                }
                                if recomputed != *writes {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "sysctl usrstack64 reply mismatch: replay {recomputed:?} != recorded {writes:?}") });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // getrlimit(RLIMIT_STACK) mirror — same posture as the usrstack64 mirror
                            // above: recompute from the box's own geometry, byte-compare against the
                            // recording (that comparison IS the divergence check), then apply.
                            if num == retrace_arch::SYS_GETRLIMIT
                                && (args[0] & !retrace_arch::RLIMIT_POSIX_FLAG) == retrace_arch::RLIMIT_STACK {
                                let recomputed = self.b.rlimit_stack_reply(args);
                                // M51 §3h: record's check on the same regions; its refusal is recorded.
                                if !reply_reachable(&mut self.b, &recomputed) {
                                    if !refusal_recorded(*ret, *err, writes, retrace_arch::EFAULT, true) {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "getrlimit stack's reply is refused on replay, but the recording answered \
                                             ret={ret:#x} err={err} with {} write(s)", writes.len()) });
                                    }
                                    self.b.apply_and_return(*ret, *err, writes);
                                    return self.finish_event();
                                }
                                if recomputed != *writes {
                                    return Err(Divergence { landmark: self.idx, pc,
                                        detail: format!(
                                            "getrlimit stack reply mismatch: replay {recomputed:?} != recorded {writes:?}") });
                                }
                                self.b.apply_and_return(*ret, *err, writes);
                                return self.finish_event();
                            }
                            // M51 §3h (C3): the pre-forward check, at the point record made it. Record makes it in
                            // its generic arm and in the three arms whose landmarks finish here (the console
                            // write, sigaction, sigaltstack), whose blocks above made it once already, which
                            // changes nothing. `sigpending` swallows a bad pointer and `sigprocmask` returns
                            // early, so neither is here. Every other landmark that reaches this line has a row
                            // with no pointer position, or none, so the call does nothing for it. It makes the
                            // same pages present as record did, and a refusal the recording does not carry is a
                            // divergence.
                            // Final-review M1: not for an iovec call. Record's iovec arm checks its own pointers
                            // in `iovec_prepare` (an invalid count answers EINVAL before the array is read), so
                            // a check here would refuse, or commit pages, where record did neither.
                            if !retrace_arch::is_iovec(num) {
                                // M55 §3g: record's pre-forward wall check, at the point it made it.
                                if let Err(m) = self.b.would_block(num, args) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "syscall {num} would block on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") });
                                }
                                // M65: record's backlog wall, at the point it made it.
                                if let Err(m) = self.b.backlog_wall(num, args) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "syscall {num} hits a full listener backlog on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") });
                                }
                                // Final review part 2, I1: a failed exec is this landmark; record made the
                                // exec pointer step (argv/envp pages too) for every 59/244, so replay does.
                                let prepared = if num == retrace_arch::SYS_EXECVE || num == retrace_arch::SYS_POSIX_SPAWN {
                                    self.b.prepare_exec_pointers(num, &args)
                                } else {
                                    self.b.prepare_forward_pointers(num, &args)
                                };
                                if let Err(e) = prepared {
                                    if !(*err && *ret == e && writes.is_empty()) {
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "syscall {num}: replay refuses a pointer (errno {e}) that the recording forwarded \
                                             (ret={ret:#x} err={err})") });
                                    }
                                }
                            }
                            // M37 dup2 mirror: the table half is a pure function of the guest's
                            // sequence, so recompute (ret, err) and byte-compare — the same posture
                            // as the fd mirror below. No host fd on replay.
                            if num == retrace_arch::SYS_DUP2 {
                                let (rret, rerr) = match self.b.fds_mut().dup2(args[0], args[1], None) {
                                    Ok((r, _)) => (r, false),
                                    Err(e) => (e, true),
                                };
                                if (rret, rerr) != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "dup2 divergence: recording says dup2({}, {}) returned ({ret}, err={err}), \
                                         the guest's own table yields ({rret}, err={rerr})", args[0], args[1]) });
                                }
                            }
                            // M38: F_DUPFD. The same table method record called, with the same
                            // guest arguments; the compare is the divergence check. The `!*err`
                            // gate is correct: every record-side error path returns before the
                            // table is touched (EBADF at `host(fd)`, EINVAL inside `dup_from`
                            // itself since the final-review fix, a host `dup` failure), so on a
                            // recorded error both tables are untouched by construction, and only
                            // a recorded SUCCESS obliges the table to agree — which is exactly
                            // when `dup_from`'s own refusal (below) is a divergence.
                            if !*err && retrace_arch::is_fcntl_dupfd(num, &args) {
                                let expect = self.b.fds_mut().dup_from(args[0], args[2]).map_err(|e| Divergence { landmark: self.idx, pc, detail: format!(
                                    "fd divergence: recording says fcntl({}, F_DUPFD, {}) returned fd {ret}, but the guest's own \
                                     table refuses it (errno {e}: EBADF = the source is closed, EINVAL = the minimum is \
                                     outside [0, DUP2_MAX_FD))", args[0], args[2]) })?;
                                if expect != *ret {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "fd divergence: recording says fcntl({}, F_DUPFD, {}) returned fd {ret}, but the guest's \
                                         own open/close sequence yields {expect}", args[0], args[2]) });
                                }
                            }
                            // M10 fd mirror. Guest fd numbers are a pure function of the guest's own
                            // open/dup/close sequence, so replay can recompute what the allocator
                            // WOULD have produced and byte-compare it against the recording — that
                            // comparison IS the divergence check (symmetry rule 1, the standard
                            // posture). This is deliberately NOT the ServiceGetSpecialPort
                            // verbatim-apply exception: that one applies blindly because a minted
                            // port name is nondeterministic and cannot be regenerated. An fd can.
                            //
                            // Replay keeps the guest-visible half of the table only; it opens no
                            // host fd, so there is nothing to bind.
                            //
                            // `dup` (M37 fix wave, final review C1) goes through `FdTable::dup`
                            // rather than `alloc`, the same method record's bind step calls with
                            // the same argument: the new slot takes the source's KIND, so a
                            // `dup(1)` alias is mirrored by `is_console_write` above on both sides.
                            // A source the replay table has closed while the recording says the
                            // dup succeeded is a divergence, reported through the same channel.
                            if !*err && retrace_arch::allocates_fd(num) {
                                let expect = if num == retrace_arch::SYS_DUP {
                                    self.b.fds_mut().dup(args[0]).map_err(|e| Divergence { landmark: self.idx, pc, detail: format!(
                                        "fd divergence: recording says dup({}) returned fd {ret}, but the guest's own \
                                         open/close sequence has that source closed (errno {e})", args[0]) })?
                                } else {
                                    self.b.fds_mut().alloc()
                                };
                                if expect != *ret {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "fd divergence: recording says syscall {num} returned fd {ret}, \
                                         but the guest's own open/close sequence yields {expect}. A \
                                         recorded HOST fd (typically >= 16) means the trace was \
                                         made before retrace numbered the guest's descriptors.") });
                                }
                            }
                            // M38: pipe. Two `alloc()`s — the same two calls `bind_returned_pair`
                            // made on record, read end first — compared to the recorded pair. An
                            // fd the table cannot produce is reported through the same channel as
                            // a wrong single fd.
                            if !*err && retrace_arch::returns_fd_pair(num) {
                                let g_r = self.b.fds_mut().alloc();
                                let g_w = self.b.fds_mut().alloc();
                                if (g_r, g_w) != (*ret, *ret1) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "fd divergence: recording says syscall {num} returned the pair \
                                         ({ret}, {ret1}), but the guest's own open/close sequence yields \
                                         ({g_r}, {g_w})") });
                                }
                            }
                            // M55: socketpair. Two `alloc()`s, `sv[0]` first: the same two calls
                            // `bind_returned_pair` made on record, compared with the 8 bytes record rewrote
                            // at `sv` and recorded as the call's write. A mismatch is a divergence that
                            // names both pairs. Then `apply_and_return` applies those bytes, and
                            // `note_fd_effects` reads them back to build the socket model, as record does.
                            if !*err {
                                if let Some(si) = retrace_arch::returns_fd_pair_out(num) {
                                    let g0 = self.b.fds_mut().alloc();
                                    let g1 = self.b.fds_mut().alloc();
                                    let want: Vec<u8> = [g0 as u32, g1 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
                                    let recorded = writes.iter().find(|r| r.ipa == args[si]).map(|r| r.bytes.clone());
                                    if recorded.as_deref() != Some(want.as_slice()) {
                                        let show = |b: &[u8]| match b.len() {
                                            8 => format!("({}, {})", u32::from_le_bytes(b[..4].try_into().unwrap()),
                                                         u32::from_le_bytes(b[4..].try_into().unwrap())),
                                            _ => format!("{b:02x?}"),
                                        };
                                        return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                            "fd divergence: recording says socketpair wrote the pair {}, but the guest's own \
                                             open/close sequence yields ({g0}, {g1})",
                                            recorded.as_deref().map_or("(no write at sv)".to_string(), show)) });
                                    }
                                }
                            }
                            if !*err && (num == retrace_arch::SYS_CLOSE
                                      || num == retrace_arch::SYS_CLOSE_NOCANCEL) {
                                // Mirror record's slot retirement so the two tables stay in step —
                                // otherwise the next alloc diverges. EVERY successful close lands
                                // here, the faked console close included: record fakes only the
                                // host half of that one and retires the slot in its own arm (M37
                                // fix round 1, review C1), so this unconditional retirement is its
                                // mirror. Before M37 the two sides disagreed on a closed console
                                // slot and nothing could see it.
                                self.b.fds_mut().close(args[0]);
                            }
                            // M51 §3g (C4): record answered `__pthread_kill(port, 0)` from its thread
                            // table; replay asks its own and compares (symmetry rule 1).
                            if num == retrace_arch::SYS_PTHREAD_KILL && args[1] == 0 {
                                let live = self.b.thread_probe(args[0] as u32);
                                if live != (*ret, *err) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                        "__pthread_kill(port {:#x}, 0): the recording answered ({ret}, err={err}), the live \
                                         thread table ({}, err={})", args[0], live.0, live.1) });
                                }
                            }
                            // M38: the mirror of record's `set_ret1` — same predicate, same value.
                            if retrace_arch::returns_fd_pair(num) { self.b.set_ret1(*ret1); }
                            // Apply recorded kernel writes + feed ret; NO real syscall executes.
                            self.b.apply_and_return(*ret, *err, writes);
                            // M48 §3c: record's generic arm and console-close arm (K6) call the
                            // same hook with the same values. They are not the only landmarks
                            // that finish here: so do those of several record arms that never
                            // call the hook (the console write, the forwarded mach traps,
                            // `sigaction`, `sigaltstack`, `sigpending`, a pended or ignored
                            // `kill`/`__pthread_kill`, and any other arm that appends a plain
                            // landmark). The hook does nothing outside its fd set, by
                            // construction, so for all but one of them this call is a no-op.
                            // The console write is the one in the fd set, and the predicate that
                            // gates record's console-write arm skips it here (pre-flight F3).
                            // Replay reaches a refusal only after an earlier divergence, so it is
                            // reported as one.
                            if !self.b.is_console_write(num, args[0]) {
                                if let Err(m) = self.b.note_fd_effects(num, args, *ret, *ret1, *err, net.as_ref()) {
                                    return Err(Divergence { landmark: self.idx, pc, detail: if retrace_arch::Unsupported::from_marked(&m).is_some() { m } else { format!(
                                        "syscall {num} refused on replay, though the recording accepted it \
                                         — replay diverged before this landmark: {m}") } });
                                }
                            }
                            // M55 §3f: the mirror of record's `record_sigpipe`: the same `sigpipe_due` on the
                            // recorded values, the same target and classification, after the write's landmark.
                            if self.b.sigpipe_due(num, args, *ret, *err) {
                                let sig = retrace_arch::SIGPIPE;
                                let target = self.b.process_signal_target(sig);
                                let kind = self.b.classify_raise(target, sig);
                                if let Some(adv) = self.mirror_raise(None, target, sig, kind, 0, true, pc, *ret, *err)? {
                                    return Ok(adv);
                                }
                            }
                            return self.finish_event();
                        }
                        // M54 t3: the mirror of record's exec arm (symmetry rule 1): the same `Box_` methods,
                        // `read_exec_call` and `exec_image`, with the same arguments, the image rebuilt from the
                        // event's bytes. Replay reads no file for an exec. A failed exec is an ordinary
                        // `Syscall` landmark and takes the generic tail above.
                        Some(Event::Exec { num: rn, args: ra, path: rpath, image: rimage, script: rscript, dylinker: rdyld,
                                           closed: rclosed, thread: rthread }) => {
                            if num != *rn || args != *ra {
                                return Err(Divergence { landmark: self.idx, pc,
                                    detail: format!("exec mismatch: live (num={num}, args={args:?}) != recorded (num={rn}, args={ra:?})") });
                            }
                            // The EIGHTH `verify_thread` site: this arm consumes a landmark and returns, so
                            // without one it is a hole. After the arm's own field comparison, so a genuine
                            // argument divergence still reports as itself.
                            self.verify_thread(*rthread, pc)?;
                            // Record's pointer check, at the same point: the pages the call reads are made present.
                            if let Err(e) = self.b.prepare_exec_pointers(num, &args) {
                                return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "exec: replay refuses a pointer (errno {e}) that the recording accepted") });
                            }
                            let call = match self.b.read_exec_call(num, args) {
                                Ok(c) if c.args_refusal.is_none() => c,
                                Ok(c) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "exec: replay refuses the argument vector ({:?}) that the recording accepted", c.args_refusal) }),
                                Err(e) => return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "exec: replay cannot read the call ({e:?}) that the recording read") }),
                            };
                            if call.path != *rpath {
                                return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "exec path mismatch: replay reads {:?} from guest memory, the recording holds {:?}",
                                    String::from_utf8_lossy(&call.path), String::from_utf8_lossy(rpath)) });
                            }
                            let img = exec::image(&call, rimage, rscript, rdyld, rclosed).map_err(|m| Divergence {
                                landmark: self.idx, pc, detail: format!("exec: {m}") })?;
                            if let Err(u) = self.b.exec_image(&img) {
                                return Err(Divergence { landmark: self.idx, pc, detail: u.marked() });
                            }
                            self.guest_task_port = None;
                            // C5, the mirror of record's release: the same `Box_` method on the same state.
                            let released = self.b.take_exec_release()
                                .map_err(|u| Divergence { landmark: self.idx, pc, detail: u.marked() })?;
                            // Final review part 2, I2: the release is TWO steps here. This one finishes the `Exec`
                            // landmark like any other (so the debugger reaches C6's exec stop at `(n, 0)`) and
                            // checks that the recording carries the Signal this release names; the next `advance()`
                            // ends the run through `signal_terminal` without running the guest
                            // (`terminal_pending`). Plain replay sees the same `Exited` and report one call later.
                            let next_sig = match self.events.get(self.idx + 1) {
                                Some(Event::Signal { sig, .. }) => Some(*sig),
                                _ => None,
                            };
                            if released != next_sig {
                                return Err(Divergence { landmark: self.idx, pc, detail: format!(
                                    "exec releases signal {released:?} on replay, but the recording's next event is {:?}",
                                    self.events.get(self.idx + 1)) });
                            }
                            return self.finish_event();
                        }
                        other => return Err(Divergence { landmark: self.idx, pc,
                            detail: format!("expected recorded syscall, got {other:?} (truncated={})", self.truncated) }),
                    }
                }
                Stop::Fault { pc, esr, far } => {
                    // M12 mirror of record's fault-delivery arm, and it must come FIRST: the
                    // disposition decides whether this fault is a crash or a delivery, exactly as
                    // it does on the record side. Placing it after the recorded-Crash verify would
                    // report "expected recorded Crash, got SignalDelivery" — a confusing divergence
                    // that reads as a recording bug and is a dispatch bug (M11 line 757's lesson).
                    //
                    // The recomputed disposition comes from the REPLAY-side table, which the
                    // serviced sigaction mirror keeps in step; that is what makes a guest which
                    // installed a handler take this branch on both sides.
                    let (sig, si_code, si_addr) = retrace_arch::siginfo_of(esr, pc, far);
                    // M16 Task 8: a hardware fault has no target port to resolve — it is always
                    // attributed to whichever thread's vCPU context trapped — so `current` is
                    // permanently correct here, matching record's fault arm, which tags its
                    // SignalDelivery with the live `thread`.
                    let cur = self.b.threads().current();
                    // M49 Ruling T3-b, M51 §3d: the question record's arm asks, of the same box state.
                    let sig = match self.b.fault_action(cur, sig) {
                        FaultAction::Deliver { .. } => return self.mirror_delivery(cur, sig, si_code, si_addr, esr, far, pc),
                        FaultAction::Crash { sig } => sig,
                    };
                    // M6 mirror of record's crash arm. The triple compare IS the divergence check
                    // (symmetry rule 1); then the final-memory landmark, exactly like Exit.
                    match self.events.get(self.idx) {
                        Some(Event::Crash { pc: rpc, esr: resr, far: rfar, sig: rsig, thread: rthread }) => {
                            if pc != *rpc || esr != *resr || far != *rfar || sig != *rsig {
                                return Err(Divergence { landmark: self.idx, pc,
                                    detail: format!("crash mismatch: live (pc={pc:#x}, esr={esr:#x}, far={far:#x}, sig={sig}) != recorded (pc={rpc:#x}, esr={resr:#x}, far={rfar:#x}, sig={rsig})") });
                            }
                            // M16 Task 11: the thread oracle (see `verify_thread`'s doc). Placed
                            // AFTER the (pc, esr, far) compare above, not before, for the usual
                            // reason: a genuine crash mismatch should be reported as itself, not
                            // masked by the thread mismatch it caused.
                            self.verify_thread(*rthread, pc)?;
                            match self.events.get(self.idx + 1) {
                                Some(Event::Snapshot { mem: final_mem, .. }) => {
                                    if let Some(d) = self.b.diff_memory(final_mem) {
                                        return Err(Divergence { landmark: self.idx + 1, pc, detail: d });
                                    }
                                    let site = symbols::crash_site(final_mem, pc, self.b.shared_region_end());
                                    return Ok(Advance::Exited(replay_report(&mut self.console, &self.b,
                                        Outcome::Crash { pc, esr, far, sig, site })));
                                }
                                other => return Err(Divergence { landmark: self.idx + 1, pc,
                                    detail: format!("expected final memory Snapshot after Crash, got {other:?}") }),
                            }
                        }
                        other => return Err(Divergence { landmark: self.idx, pc,
                            detail: format!("expected recorded Crash, got {other:?} (live fault: pc={pc:#x} far={far:#x})") }),
                    }
                }
                Stop::Other { esr } => {
                    // A hardware breakpoint (M3 debugger `continue`/scan) delivers here with an
                    // ESR_EL2 breakpoint class; surface it as `Advance::Break` BEFORE the fault
                    // fallbacks so it is not misread as a stage-2 abort. Only the debugger arms
                    // breakpoints, so this is unreachable under the plain `replay()` oracle.
                    if matches!(retrace_arch::ec_of(esr), retrace_arch::Ec::Breakpoint) {
                        return Ok(Advance::Break);
                    }
                    // A hardware watchpoint (M5 debugger) delivers here identically; surface it
                    // BEFORE the fault fallbacks. Only the debugger arms watchpoints.
                    if matches!(retrace_arch::ec_of(esr), retrace_arch::Ec::Watchpoint) {
                        return Ok(Advance::Watch { thread: self.current_thread() });
                    }
                    // A stage-2 abort: the same `resolve_stage2` record calls (M49 F1), so a page-in,
                    // a commit or (M49 F2) a conversion happens here exactly where it happened on
                    // record. A conversion parks the guest at its EL1 vector, and the next `run()`
                    // returns the `Stop::Fault` the arm above mirrors.
                    match self.b.resolve_stage2(esr) {
                        Stage2::Resolved { .. } | Stage2::Converted { .. } => continue,
                        // M50 C2: at the end of an incomplete recording `replay()` reads the marker as
                        // where the recording stopped; anywhere else it is the divergence it always was.
                        Stage2::Wall(u) =>
                            return Err(Divergence { landmark: self.idx, pc: self.b.pc(), detail: u.marked() }),
                        Stage2::Bug(why) =>
                            return Err(Divergence { landmark: self.idx, pc: self.b.pc(), detail: why }),
                    }
                }
                // Stop::Step is only produced by Box_::step(); advance drives run(), never step().
                Stop::Unsupported(u) => return Err(Divergence { landmark: self.idx, pc: self.b.position(), detail: u.marked() }),
                Stop::Step => unreachable!("replay drives run(), which never single-steps"),
            }
        }
    }

    /// Advance to exactly landmark `n` (idx == n). Errors (never re-seeks backward, and never
    /// runs past the guest's exit) as a Divergence, so the debugger's positioning is fail-loud.
    pub fn advance_to_landmark(&mut self, n: usize) -> Result<(), Divergence> {
        if n < self.idx {
            return Err(Divergence { landmark: self.idx, pc: self.position(),
                detail: format!("cannot seek backward to landmark {n} (already at {})", self.idx) });
        }
        while self.idx < n {
            // M66 (D9): a seek past the end of a recording that stopped at a wall can meet the wall's panic; it is an
            // error of the seek, as the wall's other form is, and no panic of the debugger's.
            let adv = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.advance())) {
                Ok(r) => r?,
                Err(payload) => match Unsupported::from_panic(payload.as_ref()) {
                    Some(u) => return Err(Divergence { landmark: self.idx, pc: self.position(), detail: u.marked() }),
                    None => std::panic::resume_unwind(payload),
                },
            };
            if let Advance::Exited(_) = adv {
                return Err(Divergence { landmark: self.idx, pc: self.position(),
                    detail: format!("run exited before landmark {n}") });
            }
        }
        // M12: a caught raise writes TWO landmarks at ONE stop (the syscall, then the delivery),
        // so the coordinate between them names a position the guest never occupies — the syscall
        // is completed and the frame written as one indivisible transition. M16 Task 9 gives the
        // unmasking `sigprocmask` that same two-landmark shape, for the same reason and with the
        // same consequence here, so this check now covers two arms rather than one. Overshooting
        // such a coordinate is the honest outcome; overshooting it SILENTLY is not, and every caller here is a debugger
        // seek whose whole contract is landing where it was asked to. The terminal Exit/Signal
        // pairs cannot reach this: they report through the `Exited` arm above.
        if self.idx != n {
            return Err(Divergence { landmark: self.idx, pc: self.position(), detail: format!(
                "landmark {n} is not a resumable position: it falls inside a two-event landmark \
                 pair (a caught raise's syscall and its delivery are written at one stop); the \
                 session is now at {}", self.idx) });
        }
        Ok(())
    }

    /// M65 D9: turn on the box's stream log, which `take_stream_ops` drains. Only the debugger's index pass does; the log
    /// is not part of any checkpoint and nothing reads it to decide an answer.
    pub fn enable_stream_log(&mut self) { self.b.stream_log = Some(Vec::new()); }

    /// M65 D9: whether guest descriptor `fd` is, in the model now, a stream end (a pipe, a socket pair or TCP end,
    /// or a connection to a peer outside the program) and so has bytes `last-write` can follow.
    pub fn is_stream_fd(&self, fd: u64) -> bool { self.b.is_stream_fd(fd) }

    /// M65 D9: the stream ops the calls since the last drain made, in order.
    pub fn take_stream_ops(&mut self) -> Vec<StreamOp> {
        self.b.stream_log.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// The current landmark index (how many trace events have been consumed).
    pub fn landmark(&self) -> usize { self.idx }
    /// M15: which guest thread is running at this position. The thread is a DERIVED property of
    /// `(N, K)` — a switch happens only at a clean stop boundary between windows — so this is a
    /// query about the current position, not a coordinate the caller supplies.
    ///
    /// Reads what the box already computes. The schedule is a pure function of the guest's own
    /// syscall sequence (M14), recomputed identically on replay, so this needs nothing recorded.
    ///
    /// **M41 §3a: at every position, including a landmark boundary `(N, 0)`, this names the thread
    /// that retires the next instruction.** `finish_event` settles a pending switch before a
    /// boundary is ever observed, so after a BLOCKING syscall (`__ulock_wait`, `bsdthread_terminate`,
    /// `semaphore_wait_trap`, a workq park) `(N, 0)` shows the INCOMING thread. Until M41 it showed
    /// the thread that had just blocked (M15's definition), which left every breakpoint counted by
    /// `pc()` at such a boundary blind: a phantom hit on the outgoing thread's resume pc and a missed
    /// one on the incoming thread's first instruction (M41 t0 M8). The divergence oracle is
    /// unaffected: each dispatch arm's `verify_thread` runs before `finish_event`, against the
    /// thread that issued the syscall.
    pub fn current_thread(&self) -> u32 { self.b.threads().current() as u32 }
    /// M15: every thread the guest has created, in stable index order. Exited threads STAY in the
    /// table (a `join` may arrive after the exit), so they appear here too — that is information the
    /// debugger's user wants, not noise.
    pub fn thread_summaries(&self) -> Vec<ThreadSummary> {
        let t = self.b.threads();
        (0..t.len()).map(|i| ThreadSummary {
            tid: i as u32, state: t.state_of(i), is_current: i == t.current(),
        }).collect()
    }
    /// M15: a specific thread's registers, including a BLOCKED one — impossible before this
    /// milestone. `None` for an out-of-range id, which the CLI turns into a usage error.
    pub fn dbg_regs_of(&self, tid: usize) -> Option<String> { self.b.dbg_regs_of(tid) }
    /// M43 §3g: a thread's full register context (`Box_::thread_ctx`), for the gdb-remote server.
    pub fn thread_ctx(&self, tid: usize) -> Option<ThreadCtx> { self.b.thread_ctx(tid) }
    /// M43 §3g: the readable prefix of `[va, va + len)`, by guest VA (`Box_::read_va_prefix`).
    /// `read_mem` stays the debugger CLI's all-or-nothing read.
    pub fn read_mem_prefix(&self, va: u64, len: usize) -> Vec<u8> { self.b.read_va_prefix(va, len) }
    /// M16 Task 1: `Box_::kport_of`, for the R1 measurement gate. Test-only, like `dbg_regs_of`.
    #[doc(hidden)]
    pub fn dbg_kport_of(&self, tid: usize) -> Option<u32> { self.b.kport_of(tid) }
    /// M46: `Box_::dbg_internal_state`, which includes `synthetic_tsc` and the knote table. Test-only.
    #[doc(hidden)]
    pub fn dbg_internal_state(&self) -> String { self.b.dbg_internal_state() }
    /// M46: timers armed and not yet fired. Test-only: `gcdtimer_e2e` checks the idle jump delivered its timer.
    #[doc(hidden)]
    pub fn dbg_armed_timers(&self) -> usize { self.b.dbg_kq().armed_count() }
    /// M46: write guest memory by VA at the current position. Test-only: tampering here is how
    /// `gcdtimer_e2e` reaches the replay-side validators, which a rewritten trace field cannot
    /// reach, because the mirror compares recorded fields first.
    #[doc(hidden)]
    pub fn dbg_write_mem(&mut self, va: u64, bytes: &[u8]) -> Result<(), String> { self.b.dbg_write_va(va, bytes) }
    /// Test-only (M48 Review Focus 5): the box's psynch model, so a test can plant the state an
    /// earlier silent divergence would leave (`Psynch::dbg_plant_waiter`).
    #[doc(hidden)]
    pub fn dbg_psynch_mut(&mut self) -> &mut retrace_box::psynch::Psynch { self.b.dbg_psynch_mut() }
    /// Test-only (M49 §4): the sleep model, writable, so `sleep_e2e` can plant the state an earlier
    /// silent divergence would leave and reach the mirrors' refusal paths.
    #[doc(hidden)]
    pub fn dbg_sleep_mut(&mut self) -> &mut retrace_box::sleep::SleepModel { self.b.dbg_sleep_mut() }
    /// M16 Task 4: `Box_::thread_of_port`, for the port->tid resolution gate. Test-only, like
    /// `dbg_kport_of`.
    #[doc(hidden)]
    pub fn dbg_thread_of_port(&self, port: u32) -> usize { self.b.thread_of_port(port) }

    /// Fast-follow: the fallible form, so a test can observe the FAILURE without the process
    /// aborting under it. `dbg_thread_of_port` above still panics, matching record.
    pub fn dbg_try_thread_of_port(&self, port: u32) -> Result<usize, String> {
        self.b.try_thread_of_port(port)
    }
    /// How many threads the guest has created so far. Test-only.
    #[doc(hidden)]
    pub fn b_thread_count(&self) -> usize { self.b.threads().len() }
    /// M32 Task 1 fix round 1: `Box_::dbg_window_len_for`, delegated so a test positioned at a
    /// REAL forwarded mach_msg2 landmark (via `seek`) can ask what window `forward_and_diff` would
    /// compute for its message buffer, without this bare `retrace-core`-less `retrace-box` test
    /// harness having to re-implement `retrace-core`'s routing itself. Test-only, like the other
    /// `dbg_*` delegators on this type.
    #[doc(hidden)]
    pub fn dbg_window_len_for(&self, ipa: u64) -> Option<usize> { self.b.dbg_window_len_for(ipa) }
    /// M32 Task 1 fix round 1: `Box_::dbg_window_cap`, delegated for the same reason as
    /// `dbg_window_len_for` above — lets a proof check the `restore` constructor's `window_cap`
    /// (this session's `self.b` was built by `Box_::restore`/`Box_::from_checkpoint`, the two
    /// production constructors `crates/retrace-box/tests/machmsgband.rs`'s structural proof does
    /// not reach directly) against a REAL instance rather than the source citation alone.
    #[doc(hidden)]
    pub fn dbg_window_cap(&self) -> usize { self.b.dbg_window_cap() }
    /// M32 Task 1 fix round 2 (Important C): the RAW `avail` `host_span` reports for `ipa` --
    /// distinct from `dbg_window_len_for`'s `win` (`avail.min(window_cap)`), and needed
    /// separately: the corpus walk in `machmsgband_dyn.rs` must tell a `win < window_cap` call
    /// (where `avail == win` is guaranteed, so `band == 0` follows without needing this) apart
    /// from a `win == window_cap` one (where `avail` could still exceed `window_cap`, and only
    /// this raw value says by how much). Delegates to the EXISTING `Box_::host_span_for_test`
    /// (no new `Box_`-side accessor needed) rather than adding a second box-level seam for the
    /// same underlying data `dbg_window_len_for` already reads.
    #[doc(hidden)]
    pub fn dbg_avail_for(&self, ipa: u64) -> Option<usize> {
        self.b.host_span_for_test(ipa).map(|(_, avail)| avail)
    }
    /// Peek the NEXT trace event to be consumed: its `(num, args)` when it is a `Syscall`, else
    /// `None` (a `Snapshot`/`Exit`, or past the last event). Read-only — does NOT advance the guest.
    /// Lets a discovery session recognize a target syscall landmark (e.g. `write(1, …)`) before
    /// choosing to `advance()` past it, without executing further.
    pub fn peek_syscall(&self) -> Option<(u64, [u64; 8])> {
        match self.events.get(self.idx) {
            Some(Event::Syscall { num, args, .. }) => Some((*num, *args)),
            _ => None,
        }
    }
    /// The landmark anchor: ELR_EL1 at a syscall trap (the last trap's return address), matching
    /// `Box_::position()`. Coincides with `pc()` only at a landmark boundary (K=0); after a
    /// blocking event (M41 §3a) the vCPU holds the incoming thread, and this is that thread's own
    /// saved ELR. Not sufficient on its own: a caught `SignalDelivery` is a non-blocking event that
    /// also breaks the coincidence at its `(n, 0)` — `deliver_signal_to` moves `regs.pc` to the
    /// handler but leaves the target thread's saved ELR at the interrupted pc.
    pub fn position(&self) -> u64 { self.b.position() }
    /// The live instruction pointer (reg PC) — the true position at an arbitrary (N, K) coordinate,
    /// matching `Box_::pc()`. This differs from `position()` (ELR_EL1, a syscall's return address):
    /// they coincide only at a landmark boundary (K=0); mid-window, at the initial snapshot, and at a
    /// hardware breakpoint hit, only reg PC names where the guest actually is. The M3 debugger reports this.
    /// M41 §3a: at a boundary after a blocking event this is the INCOMING thread's pc — the
    /// instruction the next step retires.
    pub fn pc(&self) -> u64 { self.b.pc() }
    /// Arm one hardware instruction breakpoint per address (one DBGBVR slot each) so a mid-window PC
    /// match surfaces from `advance()` as `Advance::Break`. The 6-slot hardware limit is enforced
    /// upstream by the debugger's `break` command, so this asserts rather than silently truncating.
    /// Cleared by `clear_breakpoints` or by dropping the session.
    pub fn arm_breakpoints(&mut self, addrs: &[u64]) {
        assert!(addrs.len() <= 6, "break command enforces the limit");
        for (slot, &va) in addrs.iter().enumerate() {
            self.b.arm_hw_breakpoint(slot, va);
        }
    }
    /// Disarm every hardware breakpoint (return the vcpu to a clean, single-step-safe state).
    pub fn clear_breakpoints(&mut self) { self.b.clear_hw_breakpoints(); }
    /// Arm one hardware write-watchpoint per (va, len) range (one DBGWVR slot each) so a watched
    /// guest store surfaces from `advance()` as `Advance::Watch`. The 4-slot hardware limit is
    /// enforced upstream by the debugger's `watch` command. Cleared by `clear_watchpoints` or drop.
    pub fn arm_watchpoints(&mut self, ranges: &[(u64, u64)]) {
        assert!(ranges.len() <= 4, "watch command enforces the limit");
        for (slot, &(va, len)) in ranges.iter().enumerate() {
            self.b.arm_hw_watchpoint(slot, va, len);
        }
    }
    /// Disarm every hardware watchpoint (single-step-safe again).
    pub fn clear_watchpoints(&mut self) { self.b.clear_hw_watchpoints(); }
    /// The fault/watch address of the last `Stop::Other` (for a watchpoint hit: the accessed VA).
    pub fn far(&self) -> u64 { self.b.watch_far() }
    /// Bring-up register dump (x0..x30, SP, PC, ELR, FAR).
    pub fn dbg_regs(&self) -> String { self.b.dbg_regs() }
    /// M42: the box's exclusive-monitor shadow (spec §3a).
    pub fn dbg_excl(&self) -> Option<Excl> { self.b.dbg_excl() }
    /// Read `len` bytes of guest memory at `va`, or None if the full `[va, va+len)` span is not
    /// mapped inside one backing (all-or-nothing — never a partial or clamped read).
    pub fn read_mem(&self, va: u64, len: usize) -> Option<Vec<u8>> {
        self.b.read_guest_checked(va, len)
    }
    /// Capture the current registers + full guest memory (for the determinism oracle / debugger).
    pub fn snapshot(&mut self) -> (retrace_trace::Regs, Vec<retrace_trace::Region>) {
        match self.b.snapshot() {
            Event::Snapshot { regs, mem } => (regs, mem),
            _ => unreachable!("Box_::snapshot always returns Event::Snapshot"),
        }
    }
    /// Byte-compare current guest memory against `expect`; Some(detail) on the first divergence.
    pub fn diff_memory(&self, expect: &[retrace_trace::Region]) -> Option<String> {
        self.b.diff_memory(expect)
    }

    /// Single-step exactly `k` instructions into the current landmark's window. Deterministic replay
    /// faults inside the window are resolved by `Box_::resolve_stage2` (a cache-window page-in or a
    /// reservation commit) and the instruction re-stepped, counting zero steps — the method
    /// `advance` calls. Errs, NAMING the window length, if the window-ending trap arrives before
    /// `k` retire (no silent clamp; the length substring is a UX contract the reverse-stepi relies
    /// on). The session is spent on Err — the guest is parked mid-window with `k` unsatisfied.
    pub fn step_insns(&mut self, k: u64) -> Result<(), String> {
        // N1: no instruction of the new image runs before a pending C5 terminal; its window is empty.
        if k > 0 && self.terminal_pending().is_some() {
            return Err(format!("window {} ends after 0 instruction(s); cannot step {k}", self.idx));
        }
        let mut done = 0;
        while done < k {
            loop {
                match self.b.step() {
                    Stop::Unsupported(u) => return Err(u.line()),
                    Stop::Step => { done += 1; done += self.b.run_steps(k - done); break; }
                    Stop::Other { esr } => match self.b.resolve_stage2(esr) {
                        Stage2::Resolved { .. } => continue,
                        // M49 F2 (Ruling T3-c): the guest is parked at its EL1 vector, as a stepped
                        // stage-1 fault leaves it (spike F2). Stepping again would execute the
                        // vector's `hvc`, so this reports what the `Stop::Fault` arm below reports.
                        Stage2::Converted { pc, far, .. } => return Err(format!(
                            "guest crashed at step {done}/{k}: pc={pc:#x} far={far:#x}")),
                        Stage2::Wall(u) => { let why = u.line(); return Err(format!("fault during step {done}/{k}: {why}")) }
                        Stage2::Bug(why) => return Err(format!("fault during step {done}/{k}: {why}")),
                    },
                    // The window ends after exactly `done` instructions — name that length; the
                    // window-ending trap is left unconsumed (the guest stays parked at it).
                    Stop::Syscall { .. } => return Err(format!(
                        "window {} ends after {done} instruction(s); cannot step {k}", self.idx)),
                    // step_insns: stepping INTO the crash — the instruction never retires; the
                    // session stays parked immediately before it.
                    Stop::Fault { pc, esr: _, far } => return Err(format!(
                        "guest crashed at step {done}/{k}: pc={pc:#x} far={far:#x}")),
                }
            }
        }
        Ok(())
    }

    /// Retire up to `max` more instructions, as many calls of `step_insns(1)` would, and say how many: any number from 0 up, because it stops before
    /// whatever needs a closer look, an instruction at one of `stops` included. What is armed stays armed, and a stop it makes is left for the step
    /// that comes next. `stops` is for breakpoints that aren't armed.
    ///
    /// Only right after a step that retired (`Box_::run_steps`).
    pub fn run_ahead(&mut self, stops: &[u64], max: u64) -> u64 {
        if stops.contains(&self.b.pc()) || stops.len() > 6 { return 0; }
        for (slot, &va) in stops.iter().enumerate() { self.b.arm_hw_breakpoint(slot, va); }
        let ran = self.b.run_steps(max);
        if !stops.is_empty() { self.b.clear_hw_breakpoints(); }
        ran
    }

    /// `run_ahead` with no stops, with what each instruction found when it ran (`Box_::run_steps_logged`).
    pub fn run_ahead_logged(&mut self, max: u64, log: &mut Vec<retrace_box::StepRegs>) -> u64 { self.b.run_steps_logged(max, log) }

    /// Every step the slow way, to compare the two.
    pub fn set_fast_steps_for_test(&mut self, on: bool) { self.b.set_fast_steps_for_test(on); }

    pub fn miscount_fast_steps_for_test(&mut self) { self.b.miscount_fast_steps_for_test(); }

    /// M40: single-step one instruction with whatever watchpoints are armed, and REPORT a
    /// watchpoint stop rather than treating it as a fault. `step_insns` hands every `Stop::Other`
    /// to `Box_::resolve_stage2`, whose pagers read the FAR as an IPA; a watchpoint's FAR
    /// is the watched VA, so the class is checked FIRST here. Measured clean at t0 M6: a
    /// pre-retire `EC=0x34` stop at exactly the write, a clean retire once disarmed, and clean
    /// stepping after re-arming. Breakpoints must NOT be armed (one fires before retire at the
    /// current pc, forever). Deterministic replay faults are handled and re-stepped exactly as in
    /// `step_insns`.
    pub fn step_watched(&mut self) -> Result<Stepped, String> {
        loop {
            match self.b.step() {
                Stop::Unsupported(u) => return Err(u.line()),
                Stop::Step => return Ok(Stepped::Retired),
                Stop::Other { esr } => {
                    if matches!(retrace_arch::ec_of(esr), retrace_arch::Ec::Watchpoint) {
                        return Ok(Stepped::Watch);
                    }
                    // The contract above, enforced (M40 final review): an armed breakpoint fires
                    // before retire, so this is a caller bug, not a fault — its FAR is no IPA, and
                    // handing it to `resolve_stage2`, whose pagers read the FAR as one, would
                    // misread it.
                    if matches!(retrace_arch::ec_of(esr), retrace_arch::Ec::Breakpoint) {
                        return Err(format!(
                            "breakpoint stop during a watch-aware step at pc {:#x}: breakpoints must \
                             NOT be armed while calling step_watched", self.b.pc()));
                    }
                    match self.b.resolve_stage2(esr) {
                        Stage2::Resolved { .. } => continue,
                        // M49 F2 (Ruling T3-c): as `step_insns`.
                        Stage2::Converted { pc, far, .. } => return Err(format!(
                            "guest crashed during a watch-aware step: pc={pc:#x} far={far:#x}")),
                        Stage2::Wall(u) => { let why = u.line(); return Err(format!("fault during a watch-aware step: {why}")) }
                        Stage2::Bug(why) => return Err(format!("fault during a watch-aware step: {why}")),
                    }
                }
                Stop::Syscall { .. } => return Ok(Stepped::AtTrap),
                Stop::Fault { pc, far, .. } => return Err(format!(
                    "guest crashed during a watch-aware step: pc={pc:#x} far={far:#x}")),
            }
        }
    }

    /// M41: single-step one instruction with whatever breakpoints AND watchpoints are armed, and
    /// report which stop, if any, it made. `step_watched`'s contract makes a breakpoint stop a
    /// caller bug; this is the step for callers that arm both — the M41 hit oracle (every hit is a
    /// hardware stop taken while single-stepping) and `continue`'s finish of the current
    /// coordinate. The exception class is checked FIRST, before any demand-paging fallback, because
    /// a breakpoint's or watchpoint's FAR is not an IPA (M40 §3a). Deterministic replay faults are
    /// handled and re-stepped exactly as in `step_insns`.
    pub fn step_armed(&mut self) -> Result<Armed, String> {
        loop {
            match self.b.step() {
                // M66 (D9): as `window_len_here`: the wall ends the window, and `advance_or_end` reports it.
                Stop::Unsupported(_) => return Ok(Armed::AtTrap),
                Stop::Step => return Ok(Armed::Retired),
                Stop::Other { esr } => {
                    match retrace_arch::ec_of(esr) {
                        retrace_arch::Ec::Breakpoint => return Ok(Armed::Break),
                        retrace_arch::Ec::Watchpoint => return Ok(Armed::Watch),
                        _ => {}
                    }
                    match self.b.resolve_stage2(esr) {
                        Stage2::Resolved { .. } => continue,
                        // M49 F2 (Ruling T3-c): a converted fault is a real guest fault; nothing retired.
                        Stage2::Converted { .. } => return Ok(Armed::Fault),
                        Stage2::Wall(u) => { let why = u.line(); return Err(format!("fault during an armed step: {why}")) }
                        Stage2::Bug(why) => return Err(format!("fault during an armed step: {why}")),
                    }
                }
                Stop::Syscall { .. } => return Ok(Armed::AtTrap),
                Stop::Fault { .. } => return Ok(Armed::Fault),
            }
        }
    }

    /// Single-step to the window-ending trap, returning the window length (instructions retired
    /// before the trap). Faults inside the window are resolved by `Box_::resolve_stage2` and
    /// re-stepped, exactly as `step_insns` does. Deterministic per (trace, landmark). The session
    /// is spent (parked at the trap).
    pub fn window_len_here(&mut self) -> Result<u64, String> {
        // Final review part 2, I2: a C5 terminal's window is empty; the guest does not run before it.
        if self.terminal_pending().is_some() { return Ok(0); }
        let mut n = 0u64;
        loop {
            match self.b.step() {
                // M66 (D9): an instruction retrace cannot run ends the window of a recording that stopped at that
                // wall, as a fault ends a crash's. A complete recording never reaches one: record ended at it.
                Stop::Unsupported(_) => return Ok(n),
                Stop::Step => { n += 1; n += self.b.run_steps(u64::MAX); }
                Stop::Other { esr } => match self.b.resolve_stage2(esr) {
                    Stage2::Resolved { .. } => continue,
                    // M49 F2 (Ruling T3-c): a converted fault ends the window as a stage-1 crash does.
                    Stage2::Converted { .. } => return Ok(n),
                    Stage2::Wall(u) => { let why = u.line(); return Err(format!("fault at step {n}: {why}")) }
                    Stage2::Bug(why) => return Err(format!("fault at step {n}: {why}")),
                },
                Stop::Syscall { .. } => return Ok(n),
                // window_len_here: the crash ENDS the final window — its length is the count of
                // retired instructions before the fault (the fault itself never retires).
                Stop::Fault { .. } => return Ok(n),
            }
        }
    }

    /// Re-open a session's trace-level constants (`events`, `truncated`) and restore a `Box_` +
    /// position from a previously captured checkpoint, skipping the landmark-0 replay a cold `open`
    /// would pay.
    pub fn from_checkpoint(trace_path: &Path, checkpoint: &SessionCheckpoint) -> Result<Self, String> {
        Self::from_checkpoint_decoded(&DecodedTrace::load(trace_path)?, checkpoint)
    }

    /// M40: `from_checkpoint` over an already-decoded trace.
    pub fn from_checkpoint_decoded(trace: &DecodedTrace, checkpoint: &SessionCheckpoint) -> Result<Self, String> {
        let b = Box_::from_checkpoint(&checkpoint.box_state);
        Ok(ReplaySession { b, events: Rc::clone(&trace.events), wakes: Rc::clone(&trace.wakes), wakes_offered: BTreeSet::new(), outside: Rc::clone(&trace.outside), outside_applied: BTreeSet::new(), idx: checkpoint.idx,
                            console: Console { stdout: checkpoint.stdout.clone(), stderr: checkpoint.stderr.clone(), sink: None },
                            guest_task_port: checkpoint.guest_task_port, truncated: trace.truncated })
    }

    /// How much memory the program has, which is what a checkpoint holds.
    pub fn memory_bytes(&self) -> usize { self.b.memory_bytes() }

    /// Capture this session's current position as a `SessionCheckpoint`.
    pub fn checkpoint(&self) -> SessionCheckpoint { self.checkpoint_like(None) }

    /// M68: the same, which shares with `like` the memory that is the same in both.
    pub fn checkpoint_like(&self, like: Option<&SessionCheckpoint>) -> SessionCheckpoint {
        SessionCheckpoint { box_state: self.b.checkpoint_like(like.map(|l| &l.box_state)), idx: self.idx, guest_task_port: self.guest_task_port,
                            stdout: self.console.stdout.clone(), stderr: self.console.stderr.clone() }
    }

    /// FP/SIMD register dump — the checkpoint determinism tests' FP half of `dbg_regs()`.
    pub fn dbg_fp_regs(&self) -> String { self.b.dbg_fp_regs() }
}

/// An in-memory-only capture of a `ReplaySession`'s complete position-varying state: `Box_`'s full
/// internal state (`BoxState`) plus the `ReplaySession` fields that vary by position: `idx`,
/// `guest_task_port`, and what the program had printed, which the report at the recording's end holds
/// whole however that end was reached (the debugger's summary reads a panic's message from it).
#[derive(Clone)]
pub struct SessionCheckpoint {
    box_state: retrace_box::BoxState,
    idx: usize,
    guest_task_port: Option<u64>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl SessionCheckpoint {
    /// How much it holds, what it shares included.
    pub fn approx_bytes(&self) -> usize {
        self.box_state.mem.iter().map(|r| r.len()).sum::<usize>() + self.stdout.len() + self.stderr.len()
    }
}

fn unique_bytes<'a>(checkpoints: impl Iterator<Item = &'a SessionCheckpoint>) -> usize {
    let (mut seen, mut held) = (std::collections::HashSet::new(), 0);
    for c in checkpoints {
        held += c.stdout.len() + c.stderr.len();
        for (at, len) in c.box_state.mem.iter().flat_map(|r| r.held()) { if seen.insert(at) { held += len; } }
    }
    held
}

/// A session-scoped, single-trace cache of `SessionCheckpoint`s keyed by trace-execution-order
/// position `(landmark N, step K)`. Purely a performance layer for `checkpointed_seek` — never
/// consulted for correctness. Only positions expensive to REACH (single-step count >=
/// `cost_gate_steps`) get stored, evicting the least-recently-used entry first once `byte_budget`
/// would be exceeded. No invalidation: a checkpoint's validity depends only on (trace file,
/// position), both fixed for this cache's lifetime — entries are only ever evicted for space.
pub struct CheckpointCache {
    entries: std::collections::BTreeMap<(usize, u64), Rc<SessionCheckpoint>>,
    recency: Vec<(usize, u64)>, // oldest-used first; touched entries move to the back
    byte_budget: usize,
    used_bytes: usize,
    cost_gate_steps: u64,
    total_single_steps: u64,
    window_lens: std::collections::BTreeMap<usize, u64>, // landmark N -> window length (fixed per trace)
    window_probe_steps: u64,
    seeks: u64, // M40: sessions opened through `checkpointed_seek` — a debugger command's cost proxy
    trace: Option<(std::path::PathBuf, DecodedTrace)>, // M40: decoded once, on first use
}

impl CheckpointCache {
    pub fn new(byte_budget: usize, cost_gate_steps: u64) -> Self {
        CheckpointCache { entries: std::collections::BTreeMap::new(), recency: Vec::new(),
                          byte_budget, used_bytes: 0, cost_gate_steps, total_single_steps: 0,
                          window_lens: std::collections::BTreeMap::new(), window_probe_steps: 0,
                          seeks: 0, trace: None }
    }

    /// M67: a cache for the recording at `trace_path` that is already decoded, so that a debugger holding several
    /// recordings of one run, or one recording twice, decodes each file once. `trace_path` is the path `decoded` and
    /// `checkpointed_seek` will be asked for, as the single-trace check compares it.
    pub fn for_trace(trace_path: &Path, trace: DecodedTrace, byte_budget: usize, cost_gate_steps: u64) -> Self {
        let mut cache = Self::new(byte_budget, cost_gate_steps);
        cache.trace = Some((trace_path.to_path_buf(), trace));
        cache
    }

    /// M40: the decoded trace this cache serves, decoding it on first use. The cache is
    /// single-trace by contract (see the struct doc), so a different path is a caller bug and
    /// fails loud.
    pub fn decoded(&mut self, trace_path: &Path) -> Result<DecodedTrace, String> {
        if let Some((p, t)) = &self.trace {
            assert_eq!(p.as_path(), trace_path, "CheckpointCache is single-trace: opened for {} but asked for {}",
                       p.display(), trace_path.display());
            return Ok(t.clone());
        }
        let t = DecodedTrace::load(trace_path)?;
        self.trace = Some((trace_path.to_path_buf(), t.clone()));
        Ok(t)
    }

    /// Total single-steps ever paid across every `checkpointed_seek` call against this cache — the
    /// cost-gating input, and the deterministic proxy the test suite uses to prove acceleration.
    pub fn total_single_steps(&self) -> u64 { self.total_single_steps }

    /// M40: sessions opened through `checkpointed_seek` against this cache. The deterministic cost
    /// proxy for one debugger command: `reverse-continue` is bounded at 3 (spec §3b), however many
    /// hits it passes.
    pub fn seeks(&self) -> u64 { self.seeks }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn used_bytes(&self) -> usize { self.used_bytes }

    /// Window length of landmark `n`, memoized: a window's length is a fixed, deterministic
    /// property of (trace, landmark), so it is measured at most once per cache lifetime. The
    /// measuring probe seeks via `checkpointed_seek` (benefiting from, and feeding, the position
    /// cache) and then single-steps the full window once. The caller must hold NO live
    /// `ReplaySession` (one VM per process). `window_probe_steps` counts the steps paid by these
    /// probes — the deterministic proxy the tests use; deliberately separate from
    /// `total_single_steps`, which counts only position-seek steps.
    pub fn window_len(&mut self, trace_path: &Path, n: usize) -> Result<u64, String> {
        if let Some(&len) = self.window_lens.get(&n) { return Ok(len); }
        let mut probe = checkpointed_seek(trace_path, self, n, 0)?;
        let len = probe.window_len_here()?;
        drop(probe); // free the VM before returning control to a caller that will open a session
        self.window_probe_steps += len;
        self.window_lens.insert(n, len);
        Ok(len)
    }

    /// Total single-steps ever paid by `window_len`'s discovery probes against this cache.
    pub fn window_probe_steps(&self) -> u64 { self.window_probe_steps }

    /// Keep `s`, which stands at step `k` of landmark `n`, whatever it took to get there: the steps are counted by whoever made them. Not where the
    /// program's memory has no room: what one shares with the last is known only once it is made.
    pub fn keep(&mut self, n: usize, k: u64, s: &ReplaySession) {
        if s.memory_bytes() > self.byte_budget || self.entries.contains_key(&(n, k)) { return; }
        let checkpoint = Rc::new(self.checkpoint_of(n, k, s));
        self.insert(n, k, checkpoint);
    }

    /// A checkpoint of `s`, which stands at `(n, k)`. It shares its memory with the one before it, where there is one.
    pub fn checkpoint_of(&self, n: usize, k: u64, s: &ReplaySession) -> SessionCheckpoint {
        let near = self.entries.range(..=(n, k)).next_back().or_else(|| self.entries.iter().next());
        s.checkpoint_like(near.map(|(_, entry)| &**entry))
    }

    /// The last step at or before `k` of landmark `n` that is kept.
    pub fn kept_before(&self, n: usize, k: u64) -> Option<u64> { self.entries.range((n, 0)..=(n, k)).next_back().map(|(key, _)| key.1) }

    fn touch(&mut self, key: (usize, u64)) {
        self.recency.retain(|&k| k != key);
        self.recency.push(key);
    }

    /// The best cached position at or before `(n, k)` in execution order, if any — shared out via
    /// `Rc` (no memory copy) and marked most-recently-used.
    fn best_at_or_before(&mut self, n: usize, k: u64) -> Option<((usize, u64), Rc<SessionCheckpoint>)> {
        let key = *self.entries.range(..=(n, k)).next_back()?.0;
        self.touch(key);
        Some((key, Rc::clone(&self.entries[&key])))
    }

    /// Record `steps_paid` toward the running total, and — only if it clears the cost gate — store
    /// `checkpoint` at `(n, k)`, evicting least-recently-used entries first while over budget.
    pub fn record_and_maybe_insert(&mut self, n: usize, k: u64, steps_paid: u64, checkpoint: impl FnOnce(&Self) -> Rc<SessionCheckpoint>) {
        self.total_single_steps += steps_paid;
        if steps_paid < self.cost_gate_steps { return; }
        let checkpoint = checkpoint(self);
        self.insert(n, k, checkpoint);
    }

    fn insert(&mut self, n: usize, k: u64, checkpoint: Rc<SessionCheckpoint>) {
        self.entries.remove(&(n, k)); // same-key overwrite: retire the old entry first
        self.recency.retain(|&key| key != (n, k));
        while self.held_with(&checkpoint) > self.byte_budget && !self.recency.is_empty() {
            let oldest = self.recency.remove(0);
            self.entries.remove(&oldest);
        }
        // A single entry over budget is never cached.
        if self.held_with(&checkpoint) <= self.byte_budget {
            self.entries.insert((n, k), checkpoint);
            self.touch((n, k));
        }
        self.used_bytes = self.held();
    }

    /// The bytes that the entries hold, each block once however many of them share it.
    fn held(&self) -> usize { unique_bytes(self.entries.values().map(|entry| &**entry)) }

    /// The same with `another` among them.
    fn held_with(&self, another: &SessionCheckpoint) -> usize { unique_bytes(self.entries.values().map(|entry| &**entry).chain([another])) }
}

/// Same contract as `seek` — the cache is purely an accelerator; a miss falls back to the cold path,
/// so no new failure mode reaches callers. On a same-window hit, resumes with only the remaining
/// `step_insns`; on an earlier-window hit, resumes with `advance_to_landmark` then `step_insns`; on
/// a miss, seeks cold. After landing, the single-step count actually paid this call (landmark
/// replay is native-speed and deliberately excluded from the cost gate) is recorded, and the
/// position stored as a fresh checkpoint if that count clears `cache`'s cost gate.
pub fn checkpointed_seek(trace_path: &Path, cache: &mut CheckpointCache, n: usize, k: u64)
    -> Result<ReplaySession, String> {
    cache.seeks += 1;
    let trace = cache.decoded(trace_path)?;
    let hit = cache.best_at_or_before(n, k);
    let (s, steps_paid) = match hit {
        Some(((n0, k0), checkpoint)) if n0 == n => {
            let mut s = ReplaySession::from_checkpoint_decoded(&trace, &checkpoint)?;
            s.step_insns(k - k0)?;
            (s, k - k0)
        }
        Some((_, checkpoint)) => {
            let mut s = ReplaySession::from_checkpoint_decoded(&trace, &checkpoint)?;
            s.advance_to_landmark(n).map_err(|d| format!("seek to landmark {n}: {}", d.detail))?;
            s.step_insns(k)?;
            (s, k)
        }
        None => {
            let mut s = ReplaySession::open_decoded(&trace)?;
            s.advance_to_landmark(n).map_err(|d| format!("seek to landmark {n}: {}", d.detail))?;
            s.step_insns(k)?;
            (s, k)
        }
    };
    cache.record_and_maybe_insert(n, k, steps_paid, |cache| Rc::new(cache.checkpoint_of(n, k, &s)));
    Ok(s)
}

/// A fresh session positioned at the M3 coordinate P = (landmark `n`, step `k`): restore from the
/// snapshot, advance to landmark `n` (the divergence oracle verifies every trap on the way), then
/// single-step `k` instructions into its window. One VM per process, so the caller must drop this
/// session before opening another. Errs (no partial session) if the seek can't be satisfied.
pub fn seek(trace_path: &Path, n: usize, k: u64) -> Result<ReplaySession, String> {
    let mut s = ReplaySession::open(trace_path)?;
    s.advance_to_landmark(n).map_err(|d| format!("seek to landmark {n}: {}", d.detail))?;
    s.step_insns(k)?;
    Ok(s)
}

pub fn replay(trace_path: &Path) -> Result<ReplayReport, Divergence> {
    replay_opts(trace_path, None)
}

/// M51 §3e: `replay`, with a live sink. Seek, checkpoint and debug sessions never take one.
pub fn replay_opts(trace_path: &Path, sink: Option<Box<dyn OutputSink>>) -> Result<ReplayReport, Divergence> {
    let mut s = ReplaySession::open(trace_path)
        .map_err(|e| Divergence { landmark: 0, pc: 0, detail: e })?;
    s.console.sink = sink;
    loop {
        // M50 §3c (C2): a wall's panic in code record and replay share is caught here, as
        // `record_box` catches it, and every stop replay cannot continue past goes to `end_or_diverge`.
        let adv = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.advance())) {
            Ok(Ok(adv)) => adv,
            Ok(Err(d)) => return s.end_or_diverge(d),
            Err(payload) => match Unsupported::from_panic(payload.as_ref()) {
                Some(u) => {
                    let d = Divergence { landmark: s.landmark(), pc: s.pc(), detail: u.marked() };
                    return s.end_or_diverge(d);
                }
                None => std::panic::resume_unwind(payload),
            },
        };
        // M42 §3f: plain replay never arms a debug register either; see record_box's twin assert.
        assert!(s.dbg_excl().is_none(), "plain replay set the exclusive shadow at landmark {}", s.landmark());
        if let Advance::Exited(report) = adv {
            if let Some(d) = s.unreached_wake().or_else(|| s.unreached_outside_write()) { return Err(d); }
            return Ok(report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retrace_trace::{OutsideWake, Regs, WakeAt};

    fn snap() -> Event { Event::Snapshot { regs: Regs { x: [0; 31], pc: 0, sp_el0: 0, cpsr: 0 }, mem: vec![] } }
    fn sys(num: u64) -> Event {
        Event::Syscall { num, args: [0; 8], ret: 0, ret1: 0, err: false, writes: vec![], thread: 0, clock: 0, net: None }
    }
    fn wake(thread: u32) -> OutsideWake { OutsideWake { thread, clock: 7, at: WakeAt::Entry, ready: vec![] } }

    fn region(ipa: u64, n: usize) -> Region { Region { ipa, bytes: vec![0; n] } }

    /// A park landmark's writes are judged against the piece's own buffer, `[lo, hi)`. The piece's regions may run to the next word past its
    /// bytes and no further (a piece of 16540 bytes was recorded with 16544, and a stricter rule called its replay a divergence), and a write
    /// that starts outside the buffer (`recvfrom`'s address length: 8 bytes beside a 65536-byte piece called a divergence of 65544 against
    /// 65536) is another argument's and is not judged.
    #[test]
    fn a_park_landmarks_writes_are_judged_by_the_pieces_own_buffer() {
        let (lo, hi) = (0x1000_0000u64, 0x1040_0000u64);
        let w = Some((lo, hi));
        assert!(park_writes_fit(&[], w, 0) && park_writes_fit(&[], None, 0), "nothing recorded fits anything");
        assert!(park_writes_fit(&[region(lo, 65536)], w, 65536) && park_writes_fit(&[region(lo, 8)], w, 8));
        assert!(park_writes_fit(&[region(lo, 16544)], w, 16540), "the capture's word padding past the piece");
        assert!(park_writes_fit(&[region(lo, 16544)], w, 16537) && park_writes_fit(&[region(lo, 16544)], w, 16543), "any piece in its word");
        assert!(!park_writes_fit(&[region(lo, 16545)], w, 16540) && !park_writes_fit(&[region(lo, 16537)], w, 16536),
            "past the word is not a piece's capture");
        assert!(!park_writes_fit(&[region(lo, 1)], w, 0), "a park that took nothing holds no bytes of its buffer");
        // Another argument's window: the address length, 8 bytes, beside a whole piece.
        let fromlen = region(0x2000_0000, 8);
        assert!(park_writes_fit(&[region(lo, 65536), fromlen.clone()], w, 65536), "a write outside the buffer is not the piece's");
        assert!(park_writes_fit(std::slice::from_ref(&fromlen), w, 0), "even on a park with no piece");
        // The buffer's own check still binds beside it.
        assert!(!park_writes_fit(&[region(lo, 65544), fromlen.clone()], w, 65536), "the piece's own regions are not loosened");
        // The buffer's end: a capture's word never runs past it, and a region that leaves it is not a piece's.
        let end = Some((lo, lo + 60));
        assert!(park_writes_fit(&[region(lo, 60)], end, 60) && park_writes_fit(&[region(lo, 60)], end, 57));
        assert!(!park_writes_fit(&[region(lo, 64)], end, 60) && !park_writes_fit(&[region(lo, 64)], end, 57), "past the buffer's end");
        // Another window of the call that overlaps the buffer (a stale register pointing into it) is judged by where it ends, and one that
        // starts before the buffer and runs past the piece is not the piece's capture either.
        assert!(park_writes_fit(&[region(lo, 65536), region(lo + 8, 64)], w, 65536));
        assert!(park_writes_fit(&[region(lo - 3, 3 + 16)], w, 16) && !park_writes_fit(&[region(lo - 3, 3 + 17 + 8)], w, 16));
        assert!(park_writes_fit(&[region(lo - 8, 8)], w, 0) && park_writes_fit(&[region(hi, 8)], w, 0), "adjacent is not overlapping");
        // A park with no buffer of its own (an in-program park, an accept, a write) records no writes.
        assert!(!park_writes_fit(&[fromlen], None, 0));
    }

    #[test]
    fn wakes_are_split_out_by_the_count_of_events_before_them() {
        let w = wake(1);
        let (events, wakes, _) = split_host(vec![snap(), sys(3), Event::OutsideWake(w.clone()), sys(4)]).unwrap();
        assert_eq!(events, vec![snap(), sys(3), sys(4)]);
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes.get(&2), Some(&w));
    }

    #[test]
    fn two_wakes_before_one_event_are_refused() {
        let evs = vec![snap(), sys(3), Event::OutsideWake(wake(0)), Event::OutsideWake(wake(1)), sys(4)];
        assert_eq!(split_host(evs).unwrap_err(), "two outside wakes before event 2");
    }

    #[test]
    fn a_loaded_trace_keeps_its_wakes_apart_from_its_events() {
        let path = std::env::temp_dir().join(format!("retrace-core-wakes-{}.bin", std::process::id()));
        let w = wake(2);
        {
            let mut wr = Writer::create(&path).unwrap();
            for e in [snap(), sys(3), Event::OutsideWake(w.clone()), sys(4)] { wr.append(&e).unwrap(); }
        }
        let t = DecodedTrace::load(&path);
        let _ = std::fs::remove_file(&path);
        let t = t.unwrap();
        assert_eq!(t.events().len(), 3);
        assert!(t.events().iter().all(|e| !matches!(e, Event::OutsideWake(_))), "no wake among the events");
        assert_eq!(t.wakes().get(&2), Some(&w));
        assert_eq!(t.wakes().len(), 1);
    }
}
