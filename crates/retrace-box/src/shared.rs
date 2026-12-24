//! Shared file mappings (record only).
//!
//! The guest's mapping of a file is a private anonymous copy (SPTM: a file page is never `hv_vm_map`ped). For a `MAP_SHARED` mapping of a regular file, retrace also maps the
//! file into its OWN address space, and keeps the two in step where that can be seen from outside the mapping:
//!
//! - **The file changes** (`write`, `ftruncate`, `open` with `O_TRUNC`, ...): after the call the new bytes are copied into the guest's copy and returned as `Region`s, which go
//!   into the call's recorded `writes`. Replay applies them like any kernel write, and never opens the file.
//! - **The stored bytes are needed outside** (a `read`, `msync`, `munmap`, `exec`, the run's end, ...): the bytes that differ from the shadow are written to the file.
//!
//! The shadow holds what both sides last agreed on, so only the program's own stores are written, and bytes that something else put in the file are left alone.
//! - **Another process changes the file** (a child, or a process that was already running): after each call, and before it is recorded, the file is compared with the shadow, and
//!   what the other process changed goes into the guest's copy as part of that call's `writes`. That is what native shows: the program sees the other's bytes. Calls retrace
//!   answers itself (a sleep, a condition variable) carry no writes and leave the change pending; after [`STALE_CALLS`] of them in a row it is a wall. The comparison is made
//!   while the mappings come to [`CHECK_CAP`] or less; above it, a `posix_spawn` beside a writable mapping is a wall instead.
//!
//! Replay builds no table (it never calls `guest_mmap_file`), so every method here does nothing there.
//!
//! All access to retrace's mapping goes through `mach_vm_read_overwrite` and `mach_vm_write`: a page past the end of the file answers with an error where a load or store
//! would raise SIGBUS in retrace.

use crate::{Box_, GRANULE};
use retrace_arch::WallCategory;
use retrace_trace::Region;

extern "C" {
    static mach_task_self_: u32;
    fn mach_vm_write(task: u32, address: u64, data: usize, count: u32) -> i32;
    fn mach_vm_read_overwrite(task: u32, address: u64, size: u64, data: u64, out: *mut u64) -> i32;
}

const PAGE: usize = GRANULE;
/// The bytes of live mappings compared with their files after each syscall. Measured (release build, M-series): a syscall is slower by 4 microseconds with 32 KiB (SQLite's
/// `-shm` region), 18 with 128 KiB, 59 with 512 KiB and 500 with 4 MiB.
const CHECK_CAP: u64 = 128 << 10;
/// How many calls in a row may leave another process's change pending: a program that watches the memory between such calls would otherwise wait for ever.
const STALE_CALLS: u32 = 64;
const MAP_SHARED: u64 = 1;
const MAP_FIXED: u64 = 0x10;
const PROT_WRITE: u64 = 2;

fn round_up(n: u64) -> u64 { n.saturating_add(PAGE as u64 - 1) & !(PAGE as u64 - 1) }

/// Which file: `(st_dev, st_ino)`.
pub(crate) type File = (i32, u64);

pub(crate) struct SharedMap {
    /// Guest range.
    pub ipa: u64,
    pub len: u64,
    pub file: File,
    /// The file's path when it was mapped, for the wall that names it.
    path: String,
    /// What the last comparison read of the file (kept to spare the allocation).
    scratch: Vec<u8>,
    /// The offset in the file of `ipa`.
    pub off: u64,
    pub writable: bool,
    /// Can retrace's own mapping be written (the descriptor was opened for writing)?
    host_writable: bool,
    /// The parts of the mapping still mapped, as offsets from `ipa` (`munmap` can take any of it).
    live: Vec<(u64, u64)>,
    /// The file's size when retrace last looked: the guest holds the file's bytes below it and zeros above.
    extent: u64,
    /// What the guest and the file last agreed on, `len` bytes.
    pub shadow: Vec<u8>,
    /// retrace's own `MAP_SHARED` mapping of the file, and its length.
    host: *mut u8,
}

impl Drop for SharedMap {
    fn drop(&mut self) {
        // SAFETY: `host` is this entry's own `mmap` of `len` bytes, reachable only through it.
        unsafe { libc::munmap(self.host as *mut _, self.len as usize); }
    }
}

/// The identity of the regular file behind the host descriptor `fd`, and its size.
pub(crate) fn regular_file(fd: i32) -> Option<(File, u64)> {
    // SAFETY: `fstat` writes only `st`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 || st.st_mode & libc::S_IFMT != libc::S_IFREG { return None; }
    Some(((st.st_dev, st.st_ino), st.st_size as u64))
}

impl SharedMap {
    /// Maps `[off, off+len)` of `fd`, writable where the descriptor allows it. `shadow` is what the guest was given.
    fn new(fd: i32, ipa: u64, off: u64, writable: bool, shadow: Vec<u8>, file: File, size: u64) -> std::io::Result<SharedMap> {
        let len = shadow.len();
        // SAFETY: `F_GETFL` reads the descriptor's flags; `mmap` at a null hint makes a new mapping that only this entry holds.
        let (host, host_writable) = unsafe {
            let rw = libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE == libc::O_RDWR;
            let prot = if rw { libc::PROT_READ | libc::PROT_WRITE } else { libc::PROT_READ };
            (libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, fd, off as libc::off_t), rw)
        };
        if host == libc::MAP_FAILED { return Err(std::io::Error::last_os_error()); }
        let mut name = [0u8; libc::PATH_MAX as usize];
        // SAFETY: `F_GETPATH` writes at most `PATH_MAX` bytes.
        let path = match unsafe { libc::fcntl(fd, libc::F_GETPATH, name.as_mut_ptr()) } {
            0 => String::from_utf8_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]).into_owned(),
            _ => "a mapped file".to_string(),
        };
        Ok(SharedMap { ipa, len: len as u64, file, path, scratch: Vec::new(), off, writable: writable && host_writable, host_writable, live: vec![(0, len as u64)],
                       extent: size, shadow, host: host as *mut u8 })
    }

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

    /// What the file holds now in `[from, to)` of this mapping (one page at most). Zeros where the file has no page.
    fn file_bytes(&self, from: usize, to: usize) -> Vec<u8> {
        let base = from - from % PAGE;
        let mut page = vec![0u8; PAGE.min(self.len as usize - base)];
        let mut got = 0u64;
        // SAFETY: the destination is `page`; the kernel checks the source and answers an error for a page past the end of the file.
        let kr = unsafe {
            mach_vm_read_overwrite(mach_task_self_, self.host as u64 + base as u64, page.len() as u64, page.as_mut_ptr() as u64, &mut got)
        };
        if kr != 0 { page.fill(0); }
        page[from - base..to - base].to_vec()
    }

    /// How far into the mapping the comparison with the file reaches: the pages the file has.
    fn checked(&self) -> u64 { round_up(self.extent.saturating_sub(self.off)).min(self.len) }

    /// Reads the file's bytes under the mapping into `scratch`, after moving `extent` past any pages the file has grown by. Where does it differ from what the guest's
    /// copy and it last agreed on? Offsets into the mapping, as runs; a page the file does not reach reads as zeros.
    fn differences(&mut self) -> Vec<(usize, usize)> {
        let mut got = 0u64;
        let mut probe = [0u8; 1];
        while self.checked() < self.len {
            // SAFETY: the destination is one byte of `probe`; the kernel checks the source and answers an error for a page past the end of the file.
            let kr = unsafe { mach_vm_read_overwrite(mach_task_self_, self.host as u64 + self.checked(), 1, probe.as_mut_ptr() as u64, &mut got) };
            if kr != 0 { break; }
            self.extent = self.off + self.checked() + PAGE as u64;
        }
        let to = self.checked();
        self.scratch.resize(to as usize, 0);
        let live = self.live.clone();
        let mut runs = Vec::new();
        for (s, l) in live {
            let (at, end) = (s.min(to) as usize, (s + l).min(to) as usize);
            if at == end { continue; }
            // One call for the whole range, and page by page only where it reaches past the end of the file.
            // SAFETY: the destination is `scratch[at..end]`; the kernel checks the source.
            let kr = unsafe {
                mach_vm_read_overwrite(mach_task_self_, self.host as u64 + at as u64, (end - at) as u64, self.scratch[at..end].as_mut_ptr() as u64, &mut got)
            };
            if kr != 0 {
                for (a, b) in self.pieces(at as u64, end as u64) {
                    let bytes = self.file_bytes(a, b);
                    self.scratch[a..b].copy_from_slice(&bytes);
                }
            }
            let mut i = at;
            while i < end {
                let page = (i / PAGE + 1) * PAGE;
                let stop = page.min(end);
                if self.scratch[i..stop] == self.shadow[i..stop] { i = stop; continue; }
                while self.scratch[i] == self.shadow[i] { i += 1; }
                let mut j = i + 1;
                while j < stop && self.scratch[j] != self.shadow[j] { j += 1; }
                runs.push((i, j));
                i = j;
            }
        }
        runs
    }

    /// Writes `bytes`, stored by the program at offset `at` of the mapping, to the file.
    fn put(&self, at: usize, bytes: &[u8]) {
        // Past the end of the file this fails, and natively the store never reaches the file either.
        // SAFETY: the source is `bytes`; the kernel checks the destination and answers an error.
        unsafe { mach_vm_write(mach_task_self_, self.host as u64 + at as u64, bytes.as_ptr() as usize, bytes.len() as u32); }
    }

}

impl Box_ {
    /// The guest's bytes at `[ipa, ipa+len)`, one page or less of a live mapping, without a copy: this is read at every syscall stop.
    fn shared_bytes(&self, ipa: u64, len: usize) -> &[u8] {
        let bk = self.backings.holding(ipa, len).expect("a live page of a shared mapping is backed");
        // SAFETY: the span lies inside the backing, and nothing writes guest memory while the slice is held (the vCPU is stopped).
        unsafe { std::slice::from_raw_parts(bk.host.add((ipa - bk.ipa) as usize), len) }
    }

    /// The bytes to compare, over the writable mappings or over all of them.
    fn shared_size(&self, writable_only: bool) -> u64 {
        self.shared.iter().filter(|m| m.writable || !writable_only).map(|m| m.checked()).sum()
    }

    /// RECORD, at a syscall stop, before the call: where the writable mappings are small enough to go over every time, what the program stored goes to their files.
    /// Larger ones are written only where [`Self::shared_before`] and the other call sites say the bytes are needed.
    pub fn shared_store(&mut self) {
        if !self.shared.is_empty() && self.shared_size(true) <= CHECK_CAP { self.shared_flush(); }
    }

    /// Is the mapping compared? Above [`CHECK_CAP`] the writable ones are not (a spawn beside one is the wall then), and the read-only ones only where all fit.
    fn shared_compared_maps(&self) -> (bool, bool) { (self.shared_size(true) <= CHECK_CAP, self.shared_size(false) <= CHECK_CAP) }

    /// RECORD, after a call that carries writes and before it is recorded: what another process changed in a mapped file goes into the guest's copy, and these are the
    /// writes that say so.
    pub fn shared_take_outside(&mut self) -> Vec<Region> {
        let mut out = Vec::new();
        if self.shared.is_empty() { return out; }
        let (writable, all) = self.shared_compared_maps();
        let mut maps = std::mem::take(&mut self.shared);
        for m in maps.iter_mut().filter(|m| if m.writable { writable } else { all }) {
            for (i, j) in m.differences() {
                let bytes = m.scratch[i..j].to_vec();
                let ipa = m.ipa + i as u64;
                self.write_guest(ipa, &bytes);
                m.shadow[i..j].copy_from_slice(&bytes);
                out.push(Region { ipa, bytes });
            }
        }
        self.shared = maps;
        self.shared_taken = true;
        out
    }

    /// RECORD, after a syscall is answered and before the program runs on: a change still pending, because the call carried no writes, may stay so for
    /// [`STALE_CALLS`] calls.
    pub fn shared_check(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.shared_taken) || self.shared.is_empty() { self.shared_stale = 0; return Ok(()); }
        let (writable, all) = self.shared_compared_maps();
        let changed = self.shared.iter_mut().filter(|m| if m.writable { writable } else { all })
            .find_map(|m| (!m.differences().is_empty()).then(|| m.path.clone()));
        let Some(path) = changed else { self.shared_stale = 0; return Ok(()) };
        self.shared_stale += 1;
        if self.shared_stale >= STALE_CALLS {
            return Err(retrace_arch::wall(WallCategory::Memory, format!("another program changed {path} while this program had it mapped shared, and {STALE_CALLS} calls in \
                a row could not take the change in: the program may be waiting for it in the memory alone")));
        }
        Ok(())
    }

    /// Writes the program's stores in the file range `[from, to)` of `m` to the file.
    fn shared_write_back(&self, m: &mut SharedMap, from: u64, to: u64) {
        if !m.writable { return; }
        let (lo, hi) = m.within(from, to.min(round_up(m.extent)));
        for (at, end) in m.pieces(lo, hi) {
            let guest = self.shared_bytes(m.ipa + at as u64, end - at);
            if guest == &m.shadow[at..end] { continue; }
            let mut i = 0;
            while i < guest.len() {
                if guest[i] == m.shadow[at + i] { i += 1; continue; }
                let mut j = i + 1;
                while j < guest.len() && guest[j] != m.shadow[at + j] { j += 1; }
                m.put(at + i, &guest[i..j]);
                i = j;
            }
            m.shadow[at..end].copy_from_slice(guest);
        }
    }

    /// The file behind `m` changed in `[from, to)`: copies its bytes into the guest where they differ, and returns those writes.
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
            m.shadow[at..end].copy_from_slice(&now);
        }
        m.extent = size;
        writes
    }

    fn shared_of_fd(&self, gfd: u64) -> Option<(i32, File, u64)> {
        let host = self.fds.host(gfd)?;
        let (file, size) = regular_file(host)?;
        self.shared.iter().any(|m| m.file == file && m.is_live()).then_some((host, file, size))
    }

    fn shared_write_back_file(&mut self, file: File, from: u64, to: u64) {
        let mut maps = std::mem::take(&mut self.shared);
        for m in maps.iter_mut().filter(|m| m.file == file) { self.shared_write_back(m, from, to); }
        self.shared = maps;
    }

    /// RECORD, before a `mmap` of a file: the stores a second mapping would read go to the file first. Two live mappings of the same bytes, one of them writable, are a wall:
    /// the two are separate copies in the guest, and neither would see the other's stores.
    pub fn shared_before_mmap(&mut self, args: [u64; 8]) -> Result<(), String> {
        let [addr, len, prot, flags, fd, off, ..] = args;
        if self.shared.is_empty() || (fd as i32) < 0 { return Ok(()); }
        let Some((_, file, _)) = self.shared_of_fd(fd) else { return Ok(()) };
        let (len, end) = (round_up(len), off.saturating_add(round_up(len)));
        self.shared_write_back_file(file, off, end);
        if flags & MAP_SHARED == 0 { return Ok(()); }
        let clash = self.shared.iter().any(|m| {
            // A FIXED mapping over the whole of an old one replaces it.
            let replaced = flags & MAP_FIXED != 0 && addr <= m.ipa && m.ipa + m.len <= addr.saturating_add(len);
            let (lo, hi) = m.within(off, end);
            m.file == file && !replaced && !m.pieces(lo, hi).is_empty() && (m.writable || prot & PROT_WRITE != 0)
        });
        if clash {
            return Err(retrace_arch::wall(WallCategory::Memory, format!("a second shared mapping of the same part of a file, one of them writable (mmap at offset \
                {off:#x}, length {len:#x}): retrace holds each mapping as its own copy, so neither would see the other's stores")));
        }
        Ok(())
    }

    /// RECORD, after a `mmap` that placed the file's bytes at `ipa`: remembers a shared mapping of a regular file.
    pub(crate) fn shared_after_mmap(&mut self, host_fd: i32, ipa: u64, off: u64, prot: u64, flags: u64, bytes: &[u8]) {
        if flags & MAP_SHARED == 0 { return; }
        let Some((file, size)) = regular_file(host_fd) else { return };
        match SharedMap::new(host_fd, ipa, off, prot & PROT_WRITE != 0, bytes.to_vec(), file, size) {
            Ok(m) => self.shared.push(m),
            Err(e) => retrace_arch::refuse!(Memory, "a shared mapping of a file that retrace cannot map itself ({e})"),
        }
    }

    /// RECORD, before any syscall is dispatched: a call that reads a mapped file, or asks for its pages to be written, sees the program's stores.
    pub fn shared_before(&mut self, num: u64, args: &[u64; 8]) {
        if self.shared.is_empty() { return; }
        match num {
            // read, pread: the range the call is about to read.
            3 | 396 | 153 | 414 => {
                let Some((host, file, _)) = self.shared_of_fd(args[0]) else { return };
                let from = if num == 153 || num == 414 { args[3] } else {
                    // SAFETY: SEEK_CUR with 0 moves nothing.
                    unsafe { libc::lseek(host, 0, libc::SEEK_CUR) }.max(0) as u64
                };
                self.shared_write_back_file(file, from, from.saturating_add(args[2]));
            }
            // readv, preadv, sendfile (its source): the whole of each mapping of the file.
            120 | 411 | 540 | 542 | 337 => {
                if let Some((_, file, _)) = self.shared_of_fd(args[0]) { self.shared_write_back_file(file, 0, u64::MAX); }
            }
            // msync
            65 | 405 => {
                let (lo, hi) = (args[0], args[0].saturating_add(args[1]));
                let mut maps = std::mem::take(&mut self.shared);
                for m in maps.iter_mut().filter(|m| m.ipa < hi && lo < m.ipa + m.len) {
                    let off = |a: u64| m.off + a.saturating_sub(m.ipa).min(m.len);
                    let (from, to) = (off(lo), off(hi));
                    self.shared_write_back(m, from, to);
                }
                self.shared = maps;
            }
            // copyfile and the clonefile family read a file named by path or descriptor: every store goes out first.
            227 | 462 | 517 => self.shared_flush(),
            _ => {}
        }
    }

    /// RECORD, after a forwarded call returned: where it changed a mapped file, the new bytes for the guest's copy, to be recorded with the call's writes.
    pub fn shared_after(&mut self, num: u64, args: &[u64; 8], ret: u64, err: bool) -> Vec<Region> {
        if self.shared.is_empty() || err { return Vec::new(); }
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
            // open, openat, open_dprotected_np with O_TRUNC: the descriptor the call returned names the file.
            5 | 398 | 463 | 464 | 216 => {
                let flags = if num == 463 || num == 464 { args[2] } else { args[1] };
                if flags & libc::O_TRUNC as u64 == 0 { return Vec::new(); }
                // The guest number is bound by the time the call returns.
                match self.shared_of_fd(ret) { Some((_, file, size)) => (file, size, None), None => return Vec::new() }
            }
            // truncate, by path
            200 => {
                let Some((file, size)) = self.read_guest_cstr(args[0], 1024).ok().and_then(|p| path_file(&p)) else { return Vec::new() };
                (file, size, None)
            }
            _ => return Vec::new(),
        };
        let mut maps = std::mem::take(&mut self.shared);
        let mut writes = Vec::new();
        for m in maps.iter_mut().filter(|m| m.file == file) {
            // A truncation: everything between the new size and the old one.
            let (from, to) = range.unwrap_or((size.min(m.extent), m.extent.max(size)));
            writes.extend(self.shared_take(m, from, to, size));
        }
        self.shared = maps;
        writes
    }

    /// The guest is giving up `[ipa, ipa+len)` (`munmap`, or a FIXED mapping over it): stores there go to the file, and the range is forgotten.
    pub(crate) fn shared_release(&mut self, ipa: u64, len: u64) {
        if self.shared.is_empty() { return; }
        let (lo, hi) = (ipa, ipa.saturating_add(round_up(len)));
        let mut maps = std::mem::take(&mut self.shared);
        for m in maps.iter_mut().filter(|m| m.ipa < hi && lo < m.ipa + m.len) {
            let (a, b) = (lo.saturating_sub(m.ipa).min(m.len), hi.saturating_sub(m.ipa).min(m.len));
            self.shared_write_back(m, m.off + a, m.off + b);
            crate::subtract_range(&mut m.live, a, b - a);
        }
        maps.retain(|m| m.is_live());
        self.shared = maps;
    }

    /// Every store the program made through a shared mapping goes to its file: the run is ending, or something outside is about to look.
    pub fn shared_flush(&mut self) {
        let mut maps = std::mem::take(&mut self.shared);
        for m in maps.iter_mut() { self.shared_write_back(m, 0, u64::MAX); }
        self.shared = maps;
    }

    /// `exec`: the mappings end with the image.
    pub fn shared_exec(&mut self) {
        self.shared_flush();
        self.shared.clear();
    }

    /// RECORD, before a `mprotect`: a mapping made writable is writable from here on, and may then clash with another one of the same bytes.
    pub fn shared_before_mprotect(&mut self, ipa: u64, len: u64, prot: u64) -> Result<(), String> {
        if self.shared.is_empty() || prot & PROT_WRITE == 0 { return Ok(()); }
        let (lo, hi) = (ipa, ipa.saturating_add(len));
        let mut newly = Vec::new();
        for (i, m) in self.shared.iter_mut().enumerate() {
            if m.ipa < hi && lo < m.ipa + m.len && m.host_writable && !m.writable { m.writable = true; newly.push(i); }
        }
        let clash = newly.iter().any(|&i| {
            let a = &self.shared[i];
            self.shared.iter().enumerate().any(|(j, b)| j != i && b.file == a.file && a.off < b.off + b.len && b.off < a.off + a.len)
        });
        if clash {
            return Err(retrace_arch::wall(WallCategory::Memory, "mprotect made a shared file mapping writable while a second mapping of the same part of the file is live: \
                retrace holds each mapping as its own copy, so neither would see the other's stores".to_string()));
        }
        Ok(())
    }

    /// RECORD, before a `posix_spawn` of a child: where the mappings are too large to compare at each stop, the child's writes to them could not be seen, so a writable
    /// one is a wall here.
    pub fn shared_before_spawn(&mut self) -> Result<(), String> {
        self.shared_flush();
        if self.shared_size(true) > CHECK_CAP {
            return Err(retrace_arch::wall(WallCategory::ProcessCreation, "posix_spawn while more than 128 KiB of writable shared file mappings are live: retrace would not \
                see what the child writes to them".to_string()));
        }
        Ok(())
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
