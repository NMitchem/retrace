//! Shared file mappings (record only).
//!
//! The guest's mapping of a file is a private anonymous copy (SPTM: a file page is never `hv_vm_map`ped). For a `MAP_SHARED` mapping of a regular file or a shared memory
//! object, retrace also maps it into its OWN address space, and keeps the two in step. The rule: a program alone is exact, and beside a second process it is as native or
//! stops at a wall, never quietly different.
//!
//! - **The file changes through a call of the program** (`write`, `ftruncate`, `open` with `O_TRUNC`, ...): the new bytes go into the guest's copy and into that call's
//!   recorded `writes`. Replay applies them like any kernel write, and never opens the file.
//! - **Stored bytes go out** (the guest's copy differs from the shadow): at every syscall stop for mappings up to [`CHECK_CAP`]; for larger ones where something could read
//!   them (a `read`, `msync`, `munmap`, a message to another process, ...), before the whole program waits, from time to time, and always at the end of the run. Where another process changed the same
//!   4 bytes, the order is unknown: a wall, and nothing of them is written.
//! - **Another process changes the file**: once after each landmark, with the schedule settled and before the program runs on, the file is compared with what both sides
//!   last agreed on, and the other's bytes go into the guest's copy and into an event of their own (`Event::OutsideWrite`), which replay applies at the same place. A
//!   large mapping is compared only when the file's size or times moved.
//!
//! Replay builds no table (it never calls `guest_mmap_file`), so every method here does nothing there.
//!
//! Retrace's mapping is read through `mach_vm_read_overwrite`, where a page past the end of the file answers with an error and not with SIGBUS, and written through
//! [`SharedMap::swap`], 8 bytes in one store: `mach_vm_write` copies less than 16 bytes byte by byte (measured), so that another process would see half a number.

use crate::{Box_, Unsupported, GRANULE};
use retrace_arch::WallCategory;
use retrace_trace::Region;

extern "C" {
    static mach_task_self_: u32;
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    fn retrace_cas8(at: *mut u8, expected: u64, new: u64) -> Swapped;
    static retrace_cas8_store: u8;
    static retrace_cas8_fault: u8;
    fn mach_vm_read_overwrite(task: u32, address: u64, size: u64, data: u64, out: *mut u64) -> i32;
    fn mach_vm_remap(target: u32, at: *mut u64, size: u64, mask: u64, flags: i32, source: u32, from: u64, copy: i32, cur: *mut i32, max: *mut i32, inherit: u32) -> i32;
    fn mach_vm_deallocate(task: u32, address: u64, size: u64) -> i32;
}

// Compares the 8 bytes at x0 with x1 and stores x2 if they are equal; returns what was there, and 1 if the store raised SIGBUS (`on_bus_error`).
std::arch::global_asm!(
    ".arch_extension lse",
    ".globl _retrace_cas8, _retrace_cas8_store, _retrace_cas8_fault",
    ".p2align 2",
    "_retrace_cas8:",
    "_retrace_cas8_store: casal x1, x2, [x0]",
    "mov x0, x1",
    "mov x1, #0",
    "ret",
    "_retrace_cas8_fault: mov x1, #1",
    "ret",
);

#[repr(C)]
struct Swapped { was: u64, failed: u64 }

/// SIGBUS while a [`BusGuard`] lives: at `retrace_cas8`'s store it makes the call return "failed"; anywhere else the default action is put back, and the fault comes again.
extern "C" fn on_bus_error(_: i32, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: the kernel passes this thread's saved state, which a handler may change.
    unsafe {
        let state = &mut (*(*(context as *mut libc::ucontext_t)).uc_mcontext).__ss;
        if state.__pc == std::ptr::addr_of!(retrace_cas8_store) as u64 { state.__pc = std::ptr::addr_of!(retrace_cas8_fault) as u64; } else { libc::signal(libc::SIGBUS, libc::SIG_DFL); }
    }
}

/// While it lives, a store of `retrace_cas8` into a page that the file no longer has fails instead of ending retrace.
struct BusGuard(libc::sigaction);

impl BusGuard {
    fn new() -> BusGuard {
        // SAFETY: `on_bus_error` has the signature SA_SIGINFO asks for, and only its own two structures are written.
        unsafe {
            let (mut new, mut old): (libc::sigaction, libc::sigaction) = (std::mem::zeroed(), std::mem::zeroed());
            new.sa_sigaction = on_bus_error as *const () as usize;
            new.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigaction(libc::SIGBUS, &new, &mut old);
            BusGuard(old)
        }
    }
}

impl Drop for BusGuard {
    // SAFETY: puts back the action `new` found.
    fn drop(&mut self) { unsafe { libc::sigaction(libc::SIGBUS, &self.0, std::ptr::null_mut()); } }
}

const PAGE: usize = GRANULE;
/// What two processes may not both change between two comparisons: smaller would merge two updates of one value into a value neither wrote.
const UNIT: usize = 4;
/// The bytes of live mappings compared with their files after each call. Measured (release build, M-series): a syscall is slower by 4 microseconds with 32 KiB (SQLite's
/// `-shm` region), 18 with 128 KiB, 59 with 512 KiB and 500 with 4 MiB.
const CHECK_CAP: u64 = 128 << 10;
/// While a child of the program lives, writable mappings are compared whole up to this much (about 0.1 ms per MiB and call): a child may store through a mapping of its
/// own, which moves no time on the file. Above it, a spawn beside one is a wall.
const CHILD_CAP: u64 = 16 << 20;
/// How long a shared memory object may be written without a pause before the recording gives up on taking it in.
const NEVER_QUIET: u64 = 1_000_000_000;
const MAP_SHARED: u64 = 1;
const PROT_WRITE: u64 = 2;

fn round_up(n: u64) -> u64 { n.saturating_add(PAGE as u64 - 1) & !(PAGE as u64 - 1) }

/// Which file: `(st_dev, st_ino)`. A shared memory object has neither, and is `(-1, a hash of its name)`.
pub(crate) type File = (i32, u64);

/// The size and times of a file: a change by a `write` or `ftruncate` of any process moves them at once (measured, APFS; a store through a mapping does not).
#[derive(Clone, Copy, PartialEq, Default)]
struct Stamp { size: i64, mtime: (i64, i64), ctime: (i64, i64) }

/// Everything this module keeps.
#[derive(Default)]
pub(crate) struct SharedState {
    maps: Vec<SharedMap>,
    /// The host descriptors `shm_open` returned, and the names, which are all that tells two such objects apart.
    shm: Vec<(i32, String)>,
    /// Did the program hold a child when the files were last compared? The comparison after the last one is reaped is still the whole one.
    child: bool,
    /// Was the call before this comparison one that takes or gives up a lock?
    locked: bool,
    /// The first wall found while writing stored bytes out.
    conflict: Option<String>,
    /// When the large mappings were last written, and what that cost (nanoseconds).
    flushed: (u64, u64),
}

struct SharedMap {
    /// Guest range.
    ipa: u64,
    len: u64,
    file: File,
    /// The file's path when it was mapped, for the wall that names it.
    path: String,
    /// The offset in the file of `ipa`.
    off: u64,
    writable: bool,
    /// Can this user write the file (so another of their programs could)?
    others_change: bool,
    /// Can retrace's own mapping be written (the descriptor was opened for writing)?
    host_writable: bool,
    /// The parts of the mapping still mapped, as offsets from `ipa` (`munmap` can take any of it).
    live: Vec<(u64, u64)>,
    /// The file's size when retrace last looked: the guest holds the file's bytes below it and zeros above.
    extent: u64,
    /// What the guest and the file last agreed on, `len` bytes. Empty for a mapping the program cannot write, whose own copy says it.
    shadow: Vec<u8>,
    /// What the last comparison read of the file (kept to spare the allocation).
    scratch: Vec<u8>,
    /// For a large mapping: the file's size and times when it was last compared, and whether they have moved since.
    stamp: Stamp,
    suspect: bool,
    /// The program's own call changed the file since it was last read whole: another process's change could hide behind the stamp that call left, so it is read
    /// again once that is cheap enough, at this time and after a read that cost this long (nanoseconds).
    doubt: bool,
    read_at: (u64, u64),
    /// retrace's own `MAP_SHARED` mapping of the file.
    host: *mut u8,
    /// Since when every read of a shared memory object has met it being written (0: it has not).
    noisy: u64,
}

impl Drop for SharedMap {
    fn drop(&mut self) {
        // SAFETY: `host` is this entry's own `mmap` of `len` bytes, reachable only through it.
        unsafe { libc::munmap(self.host as *mut _, self.len as usize); }
    }
}

/// The size and times of the regular file `(dev, ino)`, asked by identity so that no descriptor is held.
fn stamp_of(file: File) -> Option<Stamp> {
    if file.0 < 0 { return None; }
    let path = std::ffi::CString::new(format!("/.vol/{}/{}", file.0, file.1)).ok()?;
    // SAFETY: `stat` writes only `st`; `path` is NUL-terminated.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::stat(path.as_ptr(), &mut st) } != 0 { return None; }
    Some(Stamp { size: st.st_size, mtime: (st.st_mtime, st.st_mtime_nsec), ctime: (st.st_ctime, st.st_ctime_nsec) })
}

fn fstat(fd: i32) -> Option<libc::stat> {
    // SAFETY: `fstat` writes only `st`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstat(fd, &mut st) } == 0).then_some(st)
}

/// Were the file's times set less than 10 ms ago? A second change that soon may leave them as they are.
fn young(s: Stamp) -> bool {
    // SAFETY: reads a clock.
    let wall = unsafe { clock_gettime_nsec_np(libc::CLOCK_REALTIME) };
    [s.mtime, s.ctime].iter().any(|t| wall.saturating_sub(t.0 as u64 * 1_000_000_000 + t.1 as u64) < 10_000_000)
}

fn now() -> u64 {
    // SAFETY: reads a clock.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// Can a read of the host's descriptor `fd` wait? The questions ask the host only: they are not recorded and change nothing for the program. A terminal can keep a reader
/// waiting with bytes there (`VTIME`), and of a device `poll` cannot say (`POLLNVAL`: `/dev/tty`, and `/dev/null` and `/dev/urandom` too, which never wait), where `select`
/// can. Any error counts as "may wait", since a write-out too many costs little. `flags` are those of a `recv`.
fn read_may_wait(fd: i32, flags: i32) -> bool {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: `F_GETFL` reads the descriptor's flags, `isatty` asks what it is, and `poll` writes only `p` and doesn't wait.
    unsafe {
        let status = libc::fcntl(fd, libc::F_GETFL);
        if flags & libc::MSG_DONTWAIT != 0 || (status >= 0 && status & libc::O_NONBLOCK != 0) { return false; }
        let answered = libc::poll(&mut p, 1, 0) == 1;
        let ready = answered && if p.revents & libc::POLLNVAL != 0 { selects(fd) } else { p.revents & (libc::POLLIN | libc::POLLHUP) != 0 && p.revents & libc::POLLERR == 0 };
        !ready || flags & libc::MSG_WAITALL != 0 || libc::isatty(fd) == 1
    }
}

/// Does `select` say that there is something to read at `fd`? It is asked where `poll` cannot say.
fn selects(fd: i32) -> bool {
    if !(0..libc::FD_SETSIZE as i32).contains(&fd) { return false; }
    let mut now = libc::timeval { tv_sec: 0, tv_usec: 0 };
    // SAFETY: a set of zeros is an empty one, `fd` lies in it, and `select` writes only the set and the time, and doesn't wait.
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_SET(fd, &mut set);
        libc::select(fd + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut now) == 1
    }
}

/// The identity and size of the regular file at `path` (resolved from retrace's working directory, which is the guest's).
fn path_file(path: &[u8]) -> Option<(File, u64)> {
    let c = std::ffi::CString::new(path).ok()?;
    // SAFETY: `stat` writes only `st`; `c` is NUL-terminated.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::stat(c.as_ptr(), &mut st) } != 0 || st.st_mode & libc::S_IFMT != libc::S_IFREG { return None; }
    Some(((st.st_dev, st.st_ino), st.st_size as u64))
}

impl SharedMap {
    /// The live parts of `[from, to)` (offsets into the mapping), cut at page boundaries.
    fn pieces(&self, from: u64, to: u64) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for &(s, l) in &self.live {
            let (mut at, end) = (s.max(from), (s + l).min(to));
            while at < end {
                let next = ((at / PAGE as u64 + 1) * PAGE as u64).min(end);
                out.push((at as usize, next as usize));
                at = next;
            }
        }
        out
    }

    /// Where the file range `[from, to)` falls in this mapping, as offsets into it. Empty if nowhere.
    fn within(&self, from: u64, to: u64) -> (u64, u64) {
        (from.saturating_sub(self.off).min(self.len), to.saturating_sub(self.off).min(self.len))
    }

    fn is_live(&self) -> bool { !self.live.is_empty() }

    /// How far into the mapping the file reaches, in whole pages.
    fn checked(&self) -> u64 { round_up(self.extent.saturating_sub(self.off)).min(self.len) }

    /// Reads `[from, to)` of the file under the mapping. False where the file has no such page.
    fn read(&self, from: usize, out: &mut [u8]) -> bool { Self::read_from(self.host as u64, from, out) }

    /// `read` through the mapping (or a copy of it) at `base`.
    fn read_from(base: u64, from: usize, out: &mut [u8]) -> bool {
        let mut got = 0u64;
        // SAFETY: the destination is `out`; the kernel checks the source and answers an error for a page past the end of the file.
        unsafe { mach_vm_read_overwrite(mach_task_self_, base + from as u64, out.len() as u64, out.as_mut_ptr() as u64, &mut got) == 0 }
    }

    /// What the file holds now in `[from, to)` of this mapping (one page at most). Zeros where the file has no page.
    fn file_bytes(&self, from: usize, to: usize) -> Vec<u8> {
        let base = from - from % PAGE;
        let mut page = vec![0u8; PAGE.min(self.len as usize - base)];
        if !self.read(base, &mut page) { page.fill(0); }
        page[from - base..to - base].to_vec()
    }

    /// Puts `new` at offset `at` (a multiple of 8) of the file if it holds `expected` there, in one store. What it held, or `None` where the file has no such page.
    /// Only while a [`BusGuard`] lives.
    fn swap(&self, at: usize, expected: u64, new: u64) -> Option<u64> {
        debug_assert!(at.is_multiple_of(8) && at + 8 <= round_up(self.len) as usize);
        // SAFETY: the 8 bytes lie in this entry's own mapping, which is writable when the guest's is; a missing page is the guard's.
        let s = unsafe { retrace_cas8(self.host.add(at), expected, new) };
        (s.failed == 0).then_some(s.was)
    }

    /// `read_file` of the file as it stood at one moment. A read of the live mapping copies from low to high while other processes store, and can hold a new flag beside
    /// the old number behind it, which no program sees natively. For a file, a copy-on-write copy of the mapping is a frozen one: the kernel takes write access away
    /// from every process's pages while it makes it (measured: 0 torn states in 3000 copies beside a writer that never pauses, 3000 in 3000 reads), and later stores
    /// still reach the file. False if no copy can be had. Don't simplify this to a read of the mapping, and don't use it for a shared memory object: a copy of one is
    /// not frozen (2686 of 3000 torn).
    fn read_frozen(&mut self) -> bool {
        let (mut at, mut cur, mut max) = (0u64, 0i32, 0i32);
        // SAFETY: maps a copy of this entry's own mapping at an address the kernel chooses (`VM_FLAGS_ANYWHERE` 1, `VM_INHERIT_NONE` 2).
        if unsafe { mach_vm_remap(mach_task_self_, &mut at, self.len, 0, 1, mach_task_self_, self.host as u64, 1, &mut cur, &mut max, 2) } != 0 { return false; }
        self.read_file_from(at);
        // SAFETY: `at` is the copy just made, `len` bytes, which nothing else holds.
        unsafe { mach_vm_deallocate(mach_task_self_, at, self.len); }
        true
    }

    /// `read_file` of a shared memory object, of which a copy is not frozen (measured): read until 2 whole reads in a row are equal, which were both true at the
    /// moment between them. False if it was being written every time.
    fn read_quiet(&mut self) -> bool {
        for _ in 0..16 {
            let before = self.scratch.clone();
            self.read_file();
            if self.scratch == before { return true; }
        }
        false
    }

    /// Reads the file under the mapping into `scratch`, after moving `extent` past any pages the file has grown by.
    fn read_file(&mut self) { self.read_file_from(self.host as u64) }

    /// `base` may be a frozen copy taken a moment ago while the size is asked now (of the live mapping): if the file grew in between, its new pages aren't frozen, and
    /// the next comparison mends it.
    fn read_file_from(&mut self, base: u64) {
        let mut probe = [0u8; 1];
        while self.checked() < self.len && self.read(self.checked() as usize, &mut probe) {
            self.extent = self.off + self.checked() + PAGE as u64;
        }
        let to = self.checked();
        self.scratch.resize(to as usize, 0);
        for (s, l) in self.live.clone() {
            let (at, end) = (s.min(to) as usize, (s + l).min(to) as usize);
            if at == end { continue; }
            // One call for the whole range, and page by page only where it reaches past the end of the file.
            let mut all = std::mem::take(&mut self.scratch);
            if !Self::read_from(base, at, &mut all[at..end]) {
                for (a, b) in self.pieces(at as u64, end as u64) { if !Self::read_from(base, a, &mut all[a..b]) { all[a..b].fill(0); } }
            }
            self.scratch = all;
        }
    }
}

impl Box_ {
    /// The guest's bytes at `[ipa, ipa+len)`, one page or less of a live mapping, without a copy: this is read at every syscall stop.
    fn shared_bytes(&self, ipa: u64, len: usize) -> &[u8] {
        let bk = self.backings.holding(ipa, len).expect("a live page of a shared mapping is backed");
        // SAFETY: the span lies inside the backing, and nothing writes guest memory while the slice is held (the vCPU is stopped).
        unsafe { std::slice::from_raw_parts(bk.host.add((ipa - bk.ipa) as usize), len) }
    }

    /// Is this mapping compared at every call, or only when the file's stamp moves?
    fn shared_every_call(&self, maps: &[SharedMap]) -> impl Fn(&SharedMap) -> bool {
        let sum = |which: &dyn Fn(&&SharedMap) -> bool| maps.iter().filter(which).map(SharedMap::checked).sum::<u64>();
        let (writable, all, change) = (sum(&|m| m.writable), sum(&|_| true), sum(&|m| m.others_change));
        let close = self.shared.child || self.has_live_child() || self.shared.locked;
        // A child or the holder of a lock runs as this user: a file that this user cannot write (the system's fonts, ICU's 36 MB) neither changes nor counts.
        move |m| if m.writable { writable <= CHECK_CAP || (close && writable <= CHILD_CAP) } else { all <= CHECK_CAP || (close && m.others_change && change <= CHILD_CAP) }
    }

    /// Were the large mappings last written so long ago that it is time again?
    fn shared_due(&self) -> bool { now().saturating_sub(self.shared.flushed.0) > (20 * self.shared.flushed.1).max(100_000_000) }

    fn shared_large_writable(&self) -> bool {
        self.shared.maps.iter().filter(|m| m.writable).map(SharedMap::checked).sum::<u64>() > CHECK_CAP
    }

    /// The first conflict found while stored bytes were written out, as the wall it is.
    pub fn shared_conflict(&mut self) -> Result<(), String> {
        match self.shared.conflict.take() {
            Some(m) => Err(retrace_arch::wall(WallCategory::Memory, m)),
            None => Ok(()),
        }
    }

    /// Writes the program's stores in the file range `[from, to)` of `m` to the file. `others` are the file ranges other live mappings hold.
    fn shared_write_back(&mut self, m: &mut SharedMap, others: &[(File, u64, u64)], from: u64, to: u64) {
        if !m.writable { return; }
        let (lo, hi) = m.within(from, to.min(round_up(m.extent)));
        let mut guard = None;
        // From the last word to the first: a program that stores data and then a header that counts or points to it (SQLite's WAL index, a ring buffer) has the header
        // first in the file, and another process must not see it before its data. The memory doesn't say which store came first, so a flag BEHIND its data is seen too early.
        for (at, end) in m.pieces(lo, hi).into_iter().rev() {
            if self.shared_bytes(m.ipa + at as u64, end - at) == &m.shadow[at..end] { continue; }
            guard.get_or_insert_with(BusGuard::new);
            let (first, last) = (at - at % 8, end.next_multiple_of(8).min(m.shadow.len()));
            let guest = self.shared_bytes(m.ipa + first as u64, last - first).to_vec();
            for w in (first..last).step_by(8).rev() {
                let to = (w + 8).min(last);
                let word = |bytes: &[u8]| { let mut b = [0u8; 8]; b[..bytes.len()].copy_from_slice(bytes); b };
                let (stored, agreed) = (word(&guest[w - first..to - first]), word(&m.shadow[w..to]));
                if stored == agreed { continue; }
                let here = m.off + w as u64;
                if others.iter().any(|&(f, a, b)| f == m.file && a < here + 8 && here < b) {
                    self.shared.conflict.get_or_insert(format!("the program stored into a part of {} that two of its shared mappings hold: retrace holds each as its own copy, so \
                        neither would see the other's stores", m.path));
                    continue;
                }
                // The units of the word that the program changed. What the file holds is what both agreed on, or else `swap` says what it is.
                let own: Vec<_> = (0..8).step_by(UNIT).map(|u| u..u + UNIT).filter(|u| stored[u.clone()] != agreed[u.clone()]).collect();
                let mut file = agreed;
                loop {
                    let mut new = file;
                    for u in &own { new[u.clone()].copy_from_slice(&stored[u.clone()]); }
                    match m.swap(w, u64::from_le_bytes(file), u64::from_le_bytes(new)) {
                        Some(was) if was == u64::from_le_bytes(file) => {
                            for u in &own { m.shadow[w + u.start..w + u.end].copy_from_slice(&stored[u.clone()]); }
                            break;
                        }
                        Some(was) => file = was.to_le_bytes(),
                        None => {
                            self.shared.conflict.get_or_insert(format!("what the program stored through its shared mapping of {} could not be written to the file", m.path));
                            break;
                        }
                    }
                    // Nothing of the word goes out where one of these units is another process's too: half of it would make a number that neither wrote.
                    if own.iter().any(|u| file[u.clone()] != agreed[u.clone()]) {
                        self.shared.conflict.get_or_insert(format!("another program changed {} where this program had stored through its shared mapping too: which came last is not \
                            known, and retrace will not write over the other's bytes", m.path));
                        break;
                    }
                }
            }
        }
    }

    /// Writes out the stores of the mappings `which` picks, in the file range it gives.
    fn shared_write_where(&mut self, which: impl Fn(&SharedMap) -> Option<(u64, u64)>) {
        let mut maps = std::mem::take(&mut self.shared.maps);
        let ranges: Vec<Vec<(File, u64, u64)>> = (0..maps.len()).map(|i| maps.iter().enumerate().filter(|&(j, _)| j != i)
            .flat_map(|(_, o)| o.live.iter().map(|&(s, l)| (o.file, o.off + s, o.off + s + l))).collect()).collect();
        // Several mappings of one file: from the last part of the file to the first, as within one (SQLite maps its WAL index in parts of 32 KiB, the header in the first).
        let mut order: Vec<usize> = (0..maps.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(maps[i].off));
        for i in order {
            if let Some((from, to)) = which(&maps[i]) { self.shared_write_back(&mut maps[i], &ranges[i], from, to); }
        }
        self.shared.maps = maps;
    }

    /// Every store the program made through a shared mapping goes to its file.
    pub fn shared_flush(&mut self) {
        if self.shared.maps.is_empty() { return; }
        let started = now();
        self.shared_write_where(|_| Some((0, u64::MAX)));
        self.shared.flushed = (now(), now() - started);
    }

    /// Before a wait of the whole program, `wait` timebase ticks long if it has a deadline: the stores of large mappings, which `shared_before` may have left, go to
    /// their files. A wait can be long, and Ctrl-C can end it. A wait shorter than the last write-out took is left to the rule of a tenth of a second (a sleep of
    /// 1 ms beside 256 MiB would cost 15 ms more each time, measured). A conflict found then is the wall it is anywhere, ahead of the wait. `schedule_after_block` runs on replay too, where no mapping is kept (only record's
    /// `mmap` arm calls `guest_mmap_file`, which alone adds one), so this does nothing there.
    pub(crate) fn shared_before_wait(&mut self, wait: Option<u64>) -> Result<(), Unsupported> {
        let long = wait.is_none_or(|ticks| u128::from(ticks) * 1_000_000_000 / u128::from(crate::stall::TICKS_PER_SEC) >= u128::from(self.shared.flushed.1));
        if (long || self.shared_due()) && self.shared_large_writable() { self.shared_flush(); }
        match self.shared.conflict.take() {
            Some(m) => Err(Unsupported::new(WallCategory::Memory, m)),
            None => Ok(()),
        }
    }

    /// Before the run's end is recorded: the program's last stores go to their files, and a conflict among them is a wall ahead of the end.
    pub fn shared_end(&mut self) -> Result<(), String> {
        self.shared_flush();
        self.shared_conflict()
    }

    /// Does the program hold a shared file mapping now?
    pub fn shares_files(&self) -> bool { !self.shared.maps.is_empty() }

    /// Does it hold one of a file that this user could change from outside? Then a wait takes its real time (`sleep_real_time_for_jump`): a program that looks
    /// at a mapped flag between sleeps must give the writer the time it has natively. A file only the system can write is left out.
    pub(crate) fn shares_files_others_change(&self) -> bool { self.shared.maps.iter().any(|m| m.others_change) }

    fn shared_of_fd(&self, gfd: u64) -> Option<(i32, File, u64)> {
        let host = self.fds.host(gfd)?;
        let (file, size) = self.shared_identity(host)?;
        self.shared.maps.iter().any(|m| m.file == file && m.is_live()).then_some((host, file, size))
    }

    /// Which object the host descriptor `fd` names, and its size: a regular file, or a shared memory object whose name retrace saw.
    fn shared_identity(&self, fd: i32) -> Option<(File, u64)> {
        let st = fstat(fd)?;
        match st.st_mode & libc::S_IFMT {
            libc::S_IFREG => Some(((st.st_dev, st.st_ino), st.st_size as u64)),
            0 => {
                let name = &self.shared.shm.iter().rev().find(|(h, _)| *h == fd)?.1;
                let hash = name.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
                Some(((-1, hash), st.st_size as u64))
            }
            _ => None,
        }
    }

    /// RECORD, before a `mmap` of a file: the stores the new mapping would copy go to the file first.
    pub fn shared_before_mmap(&mut self, args: [u64; 8]) {
        let [_, len, _, _, fd, off, ..] = args;
        if self.shared.maps.is_empty() || (fd as i32) < 0 { return; }
        let Some((_, file, _)) = self.shared_of_fd(fd) else { return };
        let end = off.saturating_add(round_up(len));
        self.shared_write_where(|m| (m.file == file).then_some((off, end)));
    }

    /// RECORD, after a `mmap` that placed the file's bytes at `ipa`: remembers a shared mapping of a regular file or a shared memory object.
    pub(crate) fn shared_after_mmap(&mut self, fd: i32, ipa: u64, off: u64, prot: u64, flags: u64, bytes: &[u8]) {
        if flags & MAP_SHARED == 0 || fd < 0 { return; }
        let len = bytes.len();
        // SAFETY: `F_GETFL` reads the descriptor's flags.
        let host_writable = unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_ACCMODE == libc::O_RDWR;
        let writable = prot & PROT_WRITE != 0 && host_writable;
        let Some((file, size)) = self.shared_identity(fd) else {
            // A shared memory object by a descriptor `shm_open` did not give (a `dup` of one). Read-only ones are the system's own, which stay as they were.
            if writable && fstat(fd).is_some_and(|st| st.st_mode & libc::S_IFMT == 0) {
                retrace_arch::refuse!(Memory, "a writable mapping of a shared memory object that retrace cannot name");
            }
            return;
        };
        // A shared memory object the program only reads is the system's (`com.apple.featureflags.shm` and the like): another process's changes to one are not followed.
        if file.0 < 0 && !writable { return; }
        let stamp = stamp_of(file).unwrap_or_default();
        // SAFETY: `mmap` at a null hint makes a new mapping that only this entry holds.
        let host = unsafe {
            let p = if host_writable { libc::PROT_READ | libc::PROT_WRITE } else { libc::PROT_READ };
            libc::mmap(std::ptr::null_mut(), len, p, libc::MAP_SHARED, fd, off as libc::off_t)
        };
        if host == libc::MAP_FAILED {
            retrace_arch::refuse!(Memory, "a shared mapping of a file that retrace cannot map itself ({})", std::io::Error::last_os_error());
        }
        let mut name = [0u8; libc::PATH_MAX as usize];
        // SAFETY: `F_GETPATH` writes at most `PATH_MAX` bytes.
        let path = match unsafe { libc::fcntl(fd, libc::F_GETPATH, name.as_mut_ptr()) } {
            0 => String::from_utf8_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]).into_owned(),
            _ => "a shared memory object".to_string(),
        };
        // A shared memory object is followed only when mapped writable, so it counts. SAFETY: `access` reads the NUL-terminated path `F_GETPATH` filled.
        // A deleted file that is still open has no path to ask: its owner counts.
        let others_change = file.0 < 0 || unsafe { libc::access(name.as_ptr() as *const libc::c_char, libc::W_OK) } == 0
            || fstat(fd).is_some_and(|st| st.st_nlink == 0 && st.st_uid == unsafe { libc::getuid() });
        if retrace_arch::verbose() { eprintln!("retrace: shared mapping of {path} (writable {writable}, this user can write it {others_change})"); }
        self.shared.maps.push(SharedMap { ipa, len: len as u64, file, path, off, writable, others_change, host_writable, live: vec![(0, len as u64)], extent: size,
            shadow: if writable { bytes.to_vec() } else { Vec::new() }, scratch: Vec::new(), stamp, suspect: true, doubt: false, read_at: (0, 0),
            host: host as *mut u8, noisy: 0 });
    }

    /// Does the call take a lock, and does it give one up or weaken one, or do something else that another process can see and take for a sign?
    fn lock_call(&self, num: u64, args: &[u64; 8]) -> (bool, bool) {
        match num {
            // sem_wait, sem_wait_nocancel, sem_trywait.
            271 | 420 | 272 => (true, false),
            // sem_post; close and close_nocancel, which give up the file's locks.
            273 | 6 | 399 => (false, true),
            // flock: LOCK_SH 1, LOCK_EX 2, LOCK_UN 8. A shared lock may be an exclusive one weakened.
            131 => (args[1] & 3 != 0, args[1] & 9 != 0),
            // fcntl's F_SETLK, F_SETLKW, F_SETLKWTIMEOUT and their OFD forms: `l_type` is at 20 in `struct flock`. One that cannot be read is both.
            92 | 406 if matches!(args[1], 8 | 9 | 10 | 90 | 91 | 93) => match self.read_va_checked(args[2].wrapping_add(20), 2) {
                Some(t) => {
                    let t = i16::from_le_bytes([t[0], t[1]]);
                    (t != libc::F_UNLCK, t != libc::F_WRLCK)
                }
                None => (true, true),
            },
            // An open that locks, or that only one process can do (O_EXCL): a lock taken. One that creates or empties a file: something others can see.
            5 | 398 | 216 | 463 | 464 => {
                let flags = args[if num == 463 || num == 464 { 2 } else { 1 }] as i32;
                (flags & (libc::O_EXCL | libc::O_EXLOCK | libc::O_SHLOCK) != 0, flags & (libc::O_CREAT | libc::O_TRUNC) != 0)
            }
            // link, symlink, mkdir and their `at` forms: a name that only one process can make is a lock taken, and others can see it.
            9 | 57 | 136 | 471 | 474 | 475 => (true, true),
            // unlink, rename, rmdir and theirs, and dup2, which closes a descriptor.
            10 | 472 | 128 | 465 | 488 | 137 | 90 => (false, true),
            // A write to a file: a mark that others can look for. Beside more than `CHILD_CAP` it waits for the next write-out by time.
            4 | 397 | 121 | 412 | 154 | 415 | 541 | 543 => (false, self.shared.maps.iter().filter(|m| m.writable).map(SharedMap::checked).sum::<u64>() <= CHILD_CAP),
            _ => (false, false),
        }
    }

    /// Does the guest's path at `ptr` name a FIFO? (An `openat` below a directory descriptor other than the working directory is not followed.)
    fn opens_fifo(&mut self, ptr: u64) -> bool {
        if !self.shared_large_writable() { return false; }
        let Some(c) = self.read_guest_cstr(ptr, 1024).ok().and_then(|p| std::ffi::CString::new(p).ok()) else { return false };
        // SAFETY: `stat` writes only `st`; `c` is NUL-terminated.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        unsafe { libc::stat(c.as_ptr(), &mut st) == 0 && st.st_mode & libc::S_IFMT == libc::S_IFIFO }
    }

    /// RECORD, at a syscall stop, before the call: what the program stored goes to its files where that is due, and a call that reads a mapped file finds the
    /// program's stores there.
    pub fn shared_before(&mut self, num: u64, args: &[u64; 8]) {
        if self.shared.maps.is_empty() { return; }
        // A large mapping's file that has moved since it was last compared, looked at before the program's own call can move it again.
        let every = self.shared_every_call(&self.shared.maps);
        for m in self.shared.maps.iter_mut() {
            if !every(m) && stamp_of(m.file) != Some(m.stamp) { m.suspect = true; }
        }
        // Small writable mappings are written at every stop. Large ones also before the program says something to another process, and from time to time, so that a
        // recording stopped from outside (Ctrl-C) has lost little.
        let tells = match num {
            // kill, pthread_kill, and the send family.
            37 | 328 | 27 | 28 | 133 | 401 | 402 | 413 => true,
            // connect, shutdown and sendfile: the other end of the connection sees them.
            98 | 409 | 447 | 134 | 337 => true,
            // What another program sees of a file without opening it: its size (truncate, ftruncate), mode, owner and flags (the chmod, chown and chflags families), times (utimes, futimes), attributes
            // (the setattrlist and setxattr families, removexattr), and a new name (mknod, mkfifo and theirs, shm_open, shm_unlink).
            200 | 201 | 15 | 124 | 282 | 283 | 467 | 16 | 123 | 364 | 468 | 34 | 35 | 138 | 139 | 221 | 229 | 524 | 236 | 237 | 238 | 239 | 14 | 132 | 291 | 553 | 554 | 266 | 267 => true,
            // An open of a FIFO: the open at its other end returns.
            5 | 398 | 463 | 464 => self.opens_fifo(args[if num == 463 || num == 464 { 1 } else { 0 }]),
            4 | 397 | 121 | 412 => self.fds.host(args[0]).and_then(fstat).is_some_and(|st| st.st_mode & libc::S_IFMT != libc::S_IFREG),
            // A read from outside that has nothing yet: retrace itself waits in it. At an end of a connection inside the program it never does: the thread is parked, and
            // `shared_before_wait` is asked when no other can run.
            3 | 396 | 120 | 411 | 29 | 403 => self.shared_large_writable() && !matches!(self.gkq.kind_of(args[0]), crate::gkq::FdKind::Sock(_))
                && self.fds.host(args[0]).is_some_and(|fd| read_may_wait(fd, if matches!(num, 29 | 403) { args[3] as i32 } else { 0 })),
            // tcdrain, and tcsetattr with TCSADRAIN or TCSAFLUSH: they wait until the terminal has shown what was written to it, which a stopped one (^S) does not.
            54 => matches!(args[1] as u32, 0x2000_745e | 0x8048_7415 | 0x8048_7416),
            _ => false,
        };
        // A call that TAKES a lock learns what another process left: compare after it. One that gives a lock up or weakens it says the program's bytes are there:
        // write them out before it. So does one that takes a lock: another process that fails to get it knows the program is there. A call that may do either does both.
        let (takes, gives) = self.lock_call(num, args);
        self.shared.locked = takes;
        // F_PUNCHHOLE: `shared_after` reads the whole file again.
        let tells = tells || takes || gives || (matches!(num, 92 | 406) && args[1] == libc::F_PUNCHHOLE as u64);
        if !self.shared_large_writable() || tells || self.shared_due() || self.has_live_child() { self.shared_flush(); }
        match num {
            // read, pread: the range the call is about to read.
            3 | 396 | 153 | 414 => {
                let Some((host, file, _)) = self.shared_of_fd(args[0]) else { return };
                let from = if num == 153 || num == 414 { args[3] } else {
                    // SAFETY: SEEK_CUR with 0 moves nothing.
                    unsafe { libc::lseek(host, 0, libc::SEEK_CUR) }.max(0) as u64
                };
                let to = from.saturating_add(args[2]);
                self.shared_write_where(|m| (m.file == file).then_some((from, to)));
            }
            // readv, preadv, sendfile (its source): the whole of each mapping of the file.
            120 | 411 | 540 | 542 | 337 => {
                if let Some((_, file, _)) = self.shared_of_fd(args[0]) { self.shared_write_where(|m| (m.file == file).then_some((0, u64::MAX))); }
            }
            // msync
            65 | 405 => {
                let (lo, hi) = (args[0], args[0].saturating_add(args[1]));
                self.shared_write_where(|m| (m.ipa < hi && lo < m.ipa + m.len).then(|| {
                    let off = |a: u64| m.off + a.saturating_sub(m.ipa).min(m.len);
                    (off(lo), off(hi))
                }));
            }
            // copyfile and the clonefile family read a file named by path or descriptor: every store goes out first.
            227 | 462 | 517 => self.shared_flush(),
            _ => {}
        }
    }

    /// The file behind `m` changed by the program's own call in `[from, to)`: copies its bytes into the guest where they differ, and returns those writes.
    fn shared_take(&mut self, m: &mut SharedMap, from: u64, to: u64, size: u64) -> Vec<Region> {
        let (lo, hi) = m.within(from, to);
        let mut writes = Vec::new();
        for (at, end) in m.pieces(lo, hi) {
            let now = m.file_bytes(at, end);
            let guest = self.read_guest(m.ipa + at as u64, end - at);
            if let Some(first) = now.iter().zip(&guest).position(|(a, b)| a != b) {
                let last = now.iter().zip(&guest).rposition(|(a, b)| a != b).expect("a first difference has a last");
                let ipa = m.ipa + (at + first) as u64;
                self.write_guest(ipa, &now[first..=last]);
                writes.push(Region { ipa, bytes: now[first..=last].to_vec() });
            }
            if m.writable { m.shadow[at..end].copy_from_slice(&now); }
        }
        m.extent = size;
        writes
    }

    /// RECORD, after a forwarded call returned: where it changed a mapped file, the new bytes for the guest's copy, to be recorded with the call's writes.
    pub fn shared_after(&mut self, num: u64, args: &[u64; 8], ret: u64, err: bool) -> Vec<Region> {
        if err { return Vec::new(); }
        // shm_open
        if num == 266 {
            if let (Some(host), Ok(name)) = (self.fds.host(ret), self.read_guest_cstr(args[0], 1024)) {
                self.shared.shm.push((host, String::from_utf8_lossy(&name).into_owned()));
            }
            return Vec::new();
        }
        if self.shared.maps.is_empty() { return Vec::new(); }
        let (file, size, range) = match num {
            // write, writev: the call left the offset at the end of what it wrote.
            4 | 397 | 121 | 412 => {
                let Some((host, file, size)) = self.shared_of_fd(args[0]) else { return Vec::new() };
                // SAFETY: SEEK_CUR with 0 moves nothing.
                let end = unsafe { libc::lseek(host, 0, libc::SEEK_CUR) }.max(0) as u64;
                (file, size, Some((end.saturating_sub(ret), end)))
            }
            // pwrite, pwritev
            154 | 415 | 541 | 543 => {
                let Some((_, file, size)) = self.shared_of_fd(args[0]) else { return Vec::new() };
                (file, size, Some((args[3], args[3].saturating_add(ret))))
            }
            // ftruncate
            201 => match self.shared_of_fd(args[0]) { Some((_, file, size)) => (file, size, None), None => return Vec::new() },
            // fcntl F_PUNCHHOLE: zeros somewhere in the file, the size unchanged.
            92 | 406 if args[1] == libc::F_PUNCHHOLE as u64 => match self.shared_of_fd(args[0]) {
                Some((_, file, size)) => (file, size, Some((0, size))),
                None => return Vec::new(),
            },
            // open, openat, open_dprotected_np with O_TRUNC: the descriptor the call returned names the file.
            5 | 398 | 463 | 464 | 216 => {
                let flags = if num == 463 || num == 464 { args[2] } else { args[1] };
                if flags & libc::O_TRUNC as u64 == 0 { return Vec::new(); }
                match self.shared_of_fd(ret) { Some((_, file, size)) => (file, size, None), None => return Vec::new() }
            }
            // truncate, by path
            200 => {
                let Some((file, size)) = self.read_guest_cstr(args[0], 1024).ok().and_then(|p| path_file(&p)) else { return Vec::new() };
                (file, size, None)
            }
            _ => return Vec::new(),
        };
        let mut maps = std::mem::take(&mut self.shared.maps);
        let mut writes = Vec::new();
        for m in maps.iter_mut().filter(|m| m.file == file) {
            // A truncation: everything between the new size and the old one.
            let (from, to) = range.unwrap_or((size.min(m.extent), m.extent.max(size)));
            writes.extend(self.shared_take(m, from, to, size));
            // The program's own change moved the file's stamp. Another process's could be behind it.
            if let Some(s) = stamp_of(file) { m.stamp = s; }
            m.doubt = true;
        }
        self.shared.maps = maps;
        writes
    }

    /// Where the file of `m` differs from what both sides last agreed on, as runs of offsets into the mapping (the file's bytes are then in `m.scratch`). A large
    /// mapping is read only if its file's stamp says it may have changed, or cannot be asked.
    fn shared_differences(&self, m: &mut SharedMap, every: bool) -> Option<Vec<(usize, usize)>> {
        let stamp = stamp_of(m.file);
        let started = now();
        let due = m.doubt && started.saturating_sub(m.read_at.0) > (20 * m.read_at.1).max(100_000_000);
        if !every && !m.suspect && !due && stamp == Some(m.stamp) { return Some(Vec::new()); }
        m.read_file();
        let mut runs = self.shared_runs(m);
        if !runs.is_empty() {
            // What the program is given must have stood in the file at one moment.
            let quiet = (m.file.0 >= 0 && m.read_frozen()) || m.read_quiet();
            if !quiet {
                // Nothing is taken: the last state given stands, and the next comparison tries again.
                m.suspect = true;
                if m.noisy == 0 { m.noisy = now(); }
                return (now() - m.noisy <= NEVER_QUIET).then(Vec::new);
            }
            runs = self.shared_runs(m);
        }
        m.noisy = 0;
        if let Some(s) = stamp { m.stamp = s; }
        m.suspect = stamp.is_some_and(young);
        m.doubt = false;
        m.read_at = (now(), now() - started);
        Some(runs)
    }

    /// Where `m.scratch` differs from what both sides last agreed on, as runs of offsets into the mapping.
    fn shared_runs(&self, m: &SharedMap) -> Vec<(usize, usize)> {
        let mut runs = Vec::new();
        for (at, end) in m.pieces(0, m.checked()) {
            let agreed = if m.writable { &m.shadow[at..end] } else { self.shared_bytes(m.ipa + at as u64, end - at) };
            let file = &m.scratch[at..end];
            if file == agreed { continue; }
            let mut i = 0;
            while i < file.len() {
                if file[i] == agreed[i] { i += 1; continue; }
                let mut j = i + 1;
                while j < file.len() && file[j] != agreed[j] { j += 1; }
                runs.push((at + i, at + j));
                i = j;
            }
        }
        runs
    }

    /// RECORD, once after a landmark, with the schedule settled: what another process changed in a mapped file goes into the guest's copy, and these are the writes
    /// that say so. Where the program has stored into the same 4 bytes and that is not out yet, the order is unknown: a wall.
    pub fn shared_outside(&mut self) -> Result<(Vec<Region>, Vec<Vec<u8>>), String> {
        self.shared_conflict()?;
        let (mut out, mut replaced) = (Vec::new(), Vec::new());
        let mut maps = std::mem::take(&mut self.shared.maps);
        let every = self.shared_every_call(&maps);
        let mut lost = None;
        for m in maps.iter_mut() {
            let each = every(m);
            let Some(runs) = self.shared_differences(m, each) else {
                self.shared.conflict.get_or_insert(format!("another program has written {} for a second without a pause: no state of it could be read whole", m.path));
                continue;
            };
            for (i, j) in runs {
                if m.writable {
                    let (a, b) = (i - i % UNIT, j.next_multiple_of(UNIT).min(m.shadow.len()));
                    if self.read_guest(m.ipa + a as u64, b - a) != m.shadow[a..b] { lost = Some(m.path.clone()); continue; }
                }
                let bytes = m.scratch[i..j].to_vec();
                let ipa = m.ipa + i as u64;
                replaced.push(self.read_guest(ipa, bytes.len()));
                self.write_guest(ipa, &bytes);
                if m.writable { m.shadow[i..j].copy_from_slice(&bytes); }
                out.push(Region { ipa, bytes });
            }
        }
        self.shared.maps = maps;
        self.shared.child = self.has_live_child();
        self.shared.locked = false;
        self.shared_conflict()?;
        match lost {
            Some(path) => Err(retrace_arch::wall(WallCategory::Memory, format!("another program changed {path} where this program had stored through its shared \
                mapping too: which came last is not known, and retrace will not write over the other's bytes"))),
            None => Ok((out, replaced)),
        }
    }

    /// The guest is giving up `[ipa, ipa+len)` (`munmap`, or a FIXED mapping over it): stores there go to the file, and the range is forgotten.
    pub(crate) fn shared_release(&mut self, ipa: u64, len: u64) {
        if self.shared.maps.is_empty() { return; }
        let (lo, hi) = (ipa, ipa.saturating_add(round_up(len)));
        let part = move |m: &SharedMap| (m.ipa < hi && lo < m.ipa + m.len).then(|| (lo.saturating_sub(m.ipa).min(m.len), hi.saturating_sub(m.ipa).min(m.len)));
        self.shared_write_where(|m| part(m).map(|(a, b)| (m.off + a, m.off + b)));
        for m in self.shared.maps.iter_mut() {
            if let Some((a, b)) = part(m) { crate::subtract_range(&mut m.live, a, b - a); }
        }
        self.shared.maps.retain(SharedMap::is_live);
    }

    /// `exec`: the mappings end with the image.
    pub fn shared_exec(&mut self) {
        self.shared_flush();
        self.shared.maps.clear();
    }

    /// RECORD, before a `mprotect`: a mapping made writable is writable from here on.
    pub fn shared_before_mprotect(&mut self, ipa: u64, len: u64, prot: u64) {
        if self.shared.maps.is_empty() || prot & PROT_WRITE == 0 { return; }
        let (lo, hi) = (ipa, ipa.saturating_add(len));
        let mut maps = std::mem::take(&mut self.shared.maps);
        for m in maps.iter_mut() {
            if m.ipa < hi && lo < m.ipa + m.len && m.host_writable && !m.writable {
                // What the guest holds is what both agreed on.
                m.shadow = vec![0; m.len as usize];
                for (at, end) in m.pieces(0, m.len) {
                    m.shadow[at..end].copy_from_slice(self.shared_bytes(m.ipa + at as u64, end - at));
                }
                m.writable = true;
            }
        }
        self.shared.maps = maps;
    }

    /// RECORD, before a `posix_spawn` of a child: a child's stores through its own mapping of a file do not move the file's times, so where the writable mappings are too
    /// large to compare at every call, they would not be seen: a wall here.
    pub fn shared_before_spawn(&mut self) -> Result<(), String> {
        self.shared_flush();
        self.shared_conflict()?;
        if self.shared.maps.iter().filter(|m| m.writable).map(SharedMap::checked).sum::<u64>() > CHILD_CAP {
            return Err(retrace_arch::wall(WallCategory::ProcessCreation, "posix_spawn while more than 16 MiB of writable shared file mappings are live: retrace would not \
                see what the child stores through mappings of its own".to_string()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read of a device that has something at any time cannot wait, though `poll` says of it what it says of `/dev/tty`: a write-out before each of them made a loop
    /// of short reads of `/dev/urandom` beside a large mapping three times as slow.
    #[test]
    fn a_read_of_a_device_that_always_answers_cannot_wait() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        for device in ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"] {
            let f = std::fs::File::open(device).expect(device);
            assert!(!read_may_wait(f.as_raw_fd(), 0), "{device}");
        }
        let (mut a, b) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        assert!(read_may_wait(b.as_raw_fd(), 0) && !read_may_wait(b.as_raw_fd(), libc::MSG_DONTWAIT), "nothing to read");
        a.write_all(b"a").expect("a byte");
        assert!(!read_may_wait(b.as_raw_fd(), 0) && read_may_wait(b.as_raw_fd(), libc::MSG_WAITALL), "one byte");
        assert!(read_may_wait(-1, 0), "no descriptor");
    }
}
