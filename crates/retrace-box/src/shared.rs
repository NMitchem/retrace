//! Shared file mappings (record only).
//!
//! The guest's mapping of a file is a private anonymous copy (SPTM: a file page is never `hv_vm_map`ped). For a `MAP_SHARED` mapping of a regular file or a shared memory
//! object, retrace also maps it into its OWN address space, and keeps the two in step. The rule: a program alone is exact, and beside a second process it is as native or
//! stops at a wall, never quietly different.
//!
//! - **The file changes through a call of the program** (`write`, `ftruncate`, `open` with `O_TRUNC`, ...): the new bytes go into the guest's copy and into that call's
//!   recorded `writes`. Replay applies them like any kernel write, and never opens the file.
//! - **Stored bytes go out** (the guest's copy differs from the shadow): at every syscall stop for mappings up to [`CHECK_CAP`]; for larger ones where something could read
//!   them (a `read`, `msync`, `munmap`, a message to another process, ...), from time to time, and always at the end of the run. Where another process changed the same
//!   16 bytes, the order is unknown: a wall, and nothing of them is written.
//! - **Another process changes the file**: after each call, and before it is recorded, the file is compared with what both sides last agreed on, and the other's bytes go
//!   into the guest's copy as part of that call's `writes`. A large mapping is compared only when the file's size or times moved. Calls retrace answers itself carry no
//!   writes: after one that waits (a sleep, a poll) the mapping's pages are taken out of the guest's reach until a call carries the bytes, and a read before that is a
//!   wall; after others the change stays pending, for [`STALE_CALLS`] calls.
//!
//! Replay builds no table (it never calls `guest_mmap_file`), so every method here does nothing there.
//!
//! All access to retrace's mapping goes through `mach_vm_read_overwrite` and `mach_vm_write`: a page past the end of the file answers with an error where a load or store
//! would raise SIGBUS in retrace.

use crate::{Box_, GRANULE};
use hv_sys::MemFlags;
use retrace_arch::WallCategory;
use retrace_trace::Region;

extern "C" {
    static mach_task_self_: u32;
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    fn mach_vm_write(task: u32, address: u64, data: usize, count: u32) -> i32;
    fn mach_vm_read_overwrite(task: u32, address: u64, size: u64, data: u64, out: *mut u64) -> i32;
}

const PAGE: usize = GRANULE;
/// What two processes may not both change between two comparisons: smaller would merge two updates of one value into a value neither wrote.
const UNIT: usize = 16;
/// The bytes of live mappings compared with their files after each call. Measured (release build, M-series): a syscall is slower by 4 microseconds with 32 KiB (SQLite's
/// `-shm` region), 18 with 128 KiB, 59 with 512 KiB and 500 with 4 MiB.
const CHECK_CAP: u64 = 128 << 10;
/// How many calls in a row may leave another process's change pending: a program that watches the memory between such calls would otherwise wait for ever.
const STALE_CALLS: u32 = 64;
/// While a child of the program lives, writable mappings are compared whole up to this much (about 0.1 ms per MiB and call): a child may store through a mapping of its
/// own, which moves no time on the file. Above it, a spawn beside one is a wall.
const CHILD_CAP: u64 = 16 << 20;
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
    /// Whether the call being answered has compared the files, and how many calls in a row have left a change pending.
    taken: bool,
    stale: u32,
    /// May the call being answered pass real time, and has one since a call last carried another process's bytes in?
    waiting: bool,
    waited: bool,
    /// Did the program hold a child when the files were last compared? The comparison after the last one is reaped is still the whole one.
    child: bool,
    /// Are pages taken out of the guest's reach now?
    guarded: bool,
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
    /// retrace's own `MAP_SHARED` mapping of the file.
    host: *mut u8,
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

fn now() -> u64 {
    // SAFETY: reads a clock.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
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
    fn read(&self, from: usize, out: &mut [u8]) -> bool {
        let mut got = 0u64;
        // SAFETY: the destination is `out`; the kernel checks the source and answers an error for a page past the end of the file.
        unsafe { mach_vm_read_overwrite(mach_task_self_, self.host as u64 + from as u64, out.len() as u64, out.as_mut_ptr() as u64, &mut got) == 0 }
    }

    /// What the file holds now in `[from, to)` of this mapping (one page at most). Zeros where the file has no page.
    fn file_bytes(&self, from: usize, to: usize) -> Vec<u8> {
        let base = from - from % PAGE;
        let mut page = vec![0u8; PAGE.min(self.len as usize - base)];
        if !self.read(base, &mut page) { page.fill(0); }
        page[from - base..to - base].to_vec()
    }

    /// Writes `bytes`, stored by the program at offset `at` of the mapping, to the file. False if the file would not take them.
    fn put(&self, at: usize, bytes: &[u8]) -> bool {
        // SAFETY: the source is `bytes`; the kernel checks the destination and answers an error.
        unsafe { mach_vm_write(mach_task_self_, self.host as u64 + at as u64, bytes.as_ptr() as usize, bytes.len() as u32) == 0 }
    }

    /// Reads the file under the mapping into `scratch`, after moving `extent` past any pages the file has grown by.
    fn read_file(&mut self) {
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
            if !self.read(at, &mut all[at..end]) {
                for (a, b) in self.pieces(at as u64, end as u64) { all[a..b].copy_from_slice(&self.file_bytes(a, b)); }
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
        let (writable, all) = (maps.iter().filter(|m| m.writable).map(SharedMap::checked).sum::<u64>(), maps.iter().map(SharedMap::checked).sum::<u64>());
        let children = self.shared.child || self.has_live_child();
        move |m| if m.writable { writable <= CHECK_CAP || (children && writable <= CHILD_CAP) } else { all <= CHECK_CAP }
    }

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
        for (at, end) in m.pieces(lo, hi) {
            if self.shared_bytes(m.ipa + at as u64, end - at) == &m.shadow[at..end] { continue; }
            let guest = self.shared_bytes(m.ipa + at as u64, end - at).to_vec();
            let file = m.file_bytes(at, end);
            let mut i = 0;
            while i < guest.len() {
                // The next 16-byte unit of the mapping (the first may start inside one).
                let j = (i + UNIT - (at + i) % UNIT).min(guest.len());
                let shadow = &m.shadow[at + i..at + j];
                if guest[i..j] != *shadow {
                    let here = m.off + (at + i) as u64;
                    if others.iter().any(|&(f, a, b)| f == m.file && a < here + (j - i) as u64 && here < b) {
                        self.shared.conflict.get_or_insert(format!("the program stored into a part of {} that two of its shared mappings hold: retrace holds each as its own copy, so \
                            neither would see the other's stores", m.path));
                    } else if file[i..j] != *shadow {
                        self.shared.conflict.get_or_insert(format!("another program changed {} where this program had stored through its shared mapping too: which came last is not \
                            known, and retrace will not write over the other's bytes", m.path));
                    } else if m.put(at + i, &guest[i..j]) {
                        m.shadow[at + i..at + j].copy_from_slice(&guest[i..j]);
                    } else {
                        self.shared.conflict.get_or_insert(format!("what the program stored through its shared mapping of {} could not be written to the file", m.path));
                    }
                }
                i = j;
            }
        }
    }

    /// Writes out the stores of the mappings `which` picks, in the file range it gives.
    fn shared_write_where(&mut self, which: impl Fn(&SharedMap) -> Option<(u64, u64)>) {
        let mut maps = std::mem::take(&mut self.shared.maps);
        let ranges: Vec<Vec<(File, u64, u64)>> = (0..maps.len()).map(|i| maps.iter().enumerate().filter(|&(j, _)| j != i)
            .flat_map(|(_, o)| o.live.iter().map(|&(s, l)| (o.file, o.off + s, o.off + s + l))).collect()).collect();
        for (m, others) in maps.iter_mut().zip(&ranges) {
            if let Some((from, to)) = which(m) { self.shared_write_back(m, others, from, to); }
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
        self.shared.maps.push(SharedMap { ipa, len: len as u64, file, path, off, writable, host_writable, live: vec![(0, len as u64)], extent: size,
            shadow: if writable { bytes.to_vec() } else { Vec::new() }, scratch: Vec::new(), stamp, suspect: false, host: host as *mut u8 });
    }

    /// RECORD, at a syscall stop, before the call: the pages taken away come back, what the program stored goes to its files where that is due, and a call that reads a
    /// mapped file finds the program's stores there. `waits` says the call may pass real time before it answers.
    pub fn shared_before(&mut self, num: u64, args: &[u64; 8], waits: bool) {
        self.shared_unguard();
        if self.shared.maps.is_empty() { return; }
        self.shared.waiting = waits;
        // A large mapping's file that has moved since it was last compared, looked at before the program's own call can move it again.
        let every = self.shared_every_call(&self.shared.maps);
        for m in self.shared.maps.iter_mut() {
            if !every(m) && stamp_of(m.file).is_some_and(|s| s != m.stamp) { m.suspect = true; }
        }
        // Small writable mappings are written at every stop. Large ones also before the program says something to another process, and from time to time, so that a
        // recording stopped from outside (Ctrl-C) has lost little.
        let tells = match num {
            // kill, pthread_kill, and the send family.
            37 | 328 | 27 | 28 | 133 | 401 | 402 | 413 => true,
            4 | 397 | 121 | 412 => self.fds.host(args[0]).and_then(fstat).is_some_and(|st| st.st_mode & libc::S_IFMT != libc::S_IFREG),
            _ => false,
        };
        let due = now().saturating_sub(self.shared.flushed.0) > (20 * self.shared.flushed.1).max(100_000_000);
        if !self.shared_large_writable() || tells || due || self.has_live_child() { self.shared_flush(); }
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
            // The program's own change moved the file's stamp: that is not another process's.
            if let Some(s) = stamp_of(file) { m.stamp = s; }
        }
        self.shared.maps = maps;
        writes
    }

    /// Where the file of `m` differs from what both sides last agreed on, as runs of offsets into the mapping (the file's bytes are then in `m.scratch`). A large
    /// mapping is read only if its file's stamp moved.
    fn shared_differences(&self, m: &mut SharedMap, every: bool) -> Vec<(usize, usize)> {
        let stamp = stamp_of(m.file);
        if !every && !m.suspect && stamp.is_none_or(|s| s == m.stamp) { return Vec::new(); }
        m.read_file();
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
        if let Some(s) = stamp { m.stamp = s; }
        // Differences still to be taken keep a large mapping under suspicion.
        m.suspect = !runs.is_empty();
        runs
    }

    /// RECORD, after a call that carries writes and before it is recorded: what another process changed in a mapped file goes into the guest's copy, and these are the
    /// writes that say so.
    pub fn shared_take_outside(&mut self) -> Vec<Region> {
        let mut out = Vec::new();
        if self.shared.maps.is_empty() { return out; }
        let mut maps = std::mem::take(&mut self.shared.maps);
        let every = self.shared_every_call(&maps);
        for m in maps.iter_mut() {
            let each = every(m);
            for (i, j) in self.shared_differences(m, each) {
                let bytes = m.scratch[i..j].to_vec();
                let ipa = m.ipa + i as u64;
                self.write_guest(ipa, &bytes);
                if m.writable { m.shadow[i..j].copy_from_slice(&bytes); }
                out.push(Region { ipa, bytes });
            }
            m.suspect = false;
        }
        self.shared.maps = maps;
        self.shared.taken = true;
        self.shared.child = self.has_live_child();
        // A call that waits takes the bytes before its wait is over: the comparison after it is still owed.
        if !self.shared.waiting { self.shared.waited = false; }
        out
    }

    /// RECORD, after a syscall is answered and before the program runs on (its next thread already chosen, and any wait over): a change that no call has carried in.
    /// After a wait the mapping's pages are taken away until one does; otherwise it may stay pending for [`STALE_CALLS`] calls.
    pub fn shared_check(&mut self) -> Result<(), String> {
        self.shared_conflict()?;
        let taken = std::mem::take(&mut self.shared.taken);
        let waiting = std::mem::take(&mut self.shared.waiting);
        self.shared.waited |= waiting;
        if (taken && !waiting) || self.shared.maps.is_empty() { self.shared.stale = 0; return Ok(()); }
        let mut maps = std::mem::take(&mut self.shared.maps);
        let every = self.shared_every_call(&maps);
        let mut changed = Vec::new();
        for (i, m) in maps.iter_mut().enumerate() {
            let each = every(m);
            if !self.shared_differences(m, each).is_empty() { changed.push(i); }
        }
        self.shared.maps = maps;
        let Some(&first) = changed.first() else { self.shared.stale = 0; return Ok(()) };
        if self.shared.waited {
            for i in changed { self.shared_protect(i, MemFlags(0)); }
            self.shared.guarded = true;
            return Ok(());
        }
        self.shared.stale += 1;
        if self.shared.stale >= STALE_CALLS {
            return Err(retrace_arch::wall(WallCategory::Memory, format!("another program changed {} while this program had it mapped shared, and {STALE_CALLS} calls in a row \
                could not take the change in: the program may be waiting for it in the memory alone", self.shared.maps[first].path)));
        }
        Ok(())
    }

    /// Sets the stage-2 protection of the live pages of mapping `i`. Stage 2 is the hypervisor's own: nothing of it is in the guest's memory, so replay has none of it.
    fn shared_protect(&mut self, i: usize, flags: MemFlags) {
        let m = &self.shared.maps[i];
        for (s, l) in m.live.clone() {
            self.vm.protect(self.shared.maps[i].ipa + s, l as usize, flags).expect("hv_vm_protect of a live shared mapping");
        }
    }

    fn shared_unguard(&mut self) {
        if !std::mem::take(&mut self.shared.guarded) { return; }
        for i in 0..self.shared.maps.len() { self.shared_protect(i, MemFlags::RWX); }
    }

    /// RECORD, at a stage-2 fault: the program touched pages taken away because another process changed them and no call had brought the bytes in.
    pub fn shared_guard_fault(&mut self) -> Result<(), String> {
        let at = self.fault_ipa();
        let Some(path) = self.shared.guarded.then(|| self.shared.maps.iter().find(|m| (m.ipa..m.ipa + m.len).contains(&at)).map(|m| m.path.clone())).flatten()
        else { return Ok(()) };
        self.shared_unguard();
        Err(retrace_arch::wall(WallCategory::Memory, format!("another program changed {path} while this program waited, and the program read its shared mapping before any call \
            could take the change in")))
    }

    /// The guest is giving up `[ipa, ipa+len)` (`munmap`, or a FIXED mapping over it): stores there go to the file, and the range is forgotten.
    pub(crate) fn shared_release(&mut self, ipa: u64, len: u64) {
        if self.shared.maps.is_empty() { return; }
        self.shared_unguard();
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
        self.shared.guarded = false;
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
