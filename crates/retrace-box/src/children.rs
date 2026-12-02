//! M63 t1 (spec §6a, §6c, §12): a recorded program starts a child process. The child is outside the world,
//! like a file: it runs natively and unrecorded, retrace starts it on record only, and replay starts nothing.
//! The spawn, the `wait4` of it and the `kill` of it are ordinary `Event::Syscall` landmarks whose results are
//! recorded; `note_spawn` is the one method both sides run to learn the child.
use super::*;
use exec::{ExecRefusal, FileAction, SpawnPlan};
use std::collections::BTreeSet;
use std::ffi::CString;

/// A child this program started. `fds` are the guest descriptors the child holds a copy of (the sources of its
/// `dup2` and inherit actions, and the standard descriptors it inherited), in ascending order: Task 2 marks the
/// pipe ends among them external.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child { pub pid: i32, pub reaped: bool, pub fds: Vec<u32> }

/// The children the program started, oldest first. Reaped entries stay for the life of the recording (a `kill`
/// to one is a wall, §12.3); a pid the kernel hands out again replaces its old entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Children { list: Vec<Child> }

impl Children {
    pub fn get(&self, pid: i32) -> Option<&Child> { self.list.iter().find(|c| c.pid == pid) }
    pub fn mark_reaped(&mut self, pid: i32) {
        if let Some(c) = self.list.iter_mut().find(|c| c.pid == pid) { c.reaped = true; }
    }
    pub fn add(&mut self, child: Child) {
        self.list.retain(|c| c.pid != child.pid);
        self.list.push(child);
    }
}

/// What `spawn_child` answers the call with: the landmark's return and the memory the call wrote (the pid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnOutcome { pub ret: u64, pub err: bool, pub writes: Vec<Region> }

// libSystem's file actions that the libc crate does not declare.
extern "C" {
    fn posix_spawn_file_actions_addinherit_np(fa: *mut libc::posix_spawn_file_actions_t, fd: libc::c_int) -> libc::c_int;
    fn posix_spawn_file_actions_addchdir_np(fa: *mut libc::posix_spawn_file_actions_t, path: *const libc::c_char) -> libc::c_int;
    fn posix_spawn_file_actions_addfchdir_np(fa: *mut libc::posix_spawn_file_actions_t, fd: libc::c_int) -> libc::c_int;
}

fn wall(what: impl Into<String>) -> Unsupported { Unsupported::new(WallCategory::ProcessCreation, what) }

/// `SIGKILL` and `SIGSTOP`: neither can be caught, ignored or masked, so neither goes in a spawn's sets.
/// `SA_NOCLDWAIT` (sys/signal.h).
const SA_NOCLDWAIT: u32 = 0x20;

const UNSETTABLE: [u64; 2] = [9, 17];

/// The host file actions and attributes of one child spawn, freed on drop.
struct HostSpawn {
    fa: libc::posix_spawn_file_actions_t,
    attr: libc::posix_spawnattr_t,
}

impl HostSpawn {
    fn new() -> HostSpawn {
        let mut s = HostSpawn { fa: std::ptr::null_mut(), attr: std::ptr::null_mut() };
        // SAFETY: init writes an opaque handle into each, which Drop destroys.
        unsafe {
            assert_eq!(libc::posix_spawn_file_actions_init(&mut s.fa), 0, "posix_spawn_file_actions_init");
            assert_eq!(libc::posix_spawnattr_init(&mut s.attr), 0, "posix_spawnattr_init");
        }
        s
    }
}

impl Drop for HostSpawn {
    fn drop(&mut self) {
        // SAFETY: both were initialised in `new` and are destroyed once.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.fa);
            libc::posix_spawnattr_destroy(&mut self.attr);
        }
    }
}

/// The guest descriptors a child spawn gives the child a copy of, from the guest's table and the plan alone, so
/// record and replay compute the same list: each standard descriptor still open, the source of every `dup2` that
/// is not itself an earlier action's result, and every inherit.
fn held_fds(fds: &FdTable, plan: &SpawnPlan) -> Vec<u32> {
    let mut held = BTreeSet::new();
    let mut made = BTreeSet::new();
    for n in 0..3u32 { if fds.is_open(u64::from(n)) { held.insert(n); } }
    for a in &plan.actions {
        match a {
            FileAction::Dup2 { from, to } => {
                if !made.contains(from) { held.insert(*from); }
                made.insert(*to);
            }
            FileAction::Inherit { fd } => { if !made.contains(fd) { held.insert(*fd); } made.insert(*fd); }
            FileAction::Open { fd, .. } => { made.insert(*fd); }
            FileAction::Close { fd } => { made.remove(fd); }
            FileAction::Chdir { .. } | FileAction::Fchdir { .. } => {}
        }
    }
    held.into_iter().collect()
}

impl Box_ {
    /// Whether `kill(pid, sig)` names a child of this program that has not been reaped (the arm that forwards
    /// it, record and replay alike). `arg` is the call's x0: a `pid_t` in its low 32 bits.
    pub fn live_child(&self, arg: u64) -> bool {
        self.children.get(arg as u32 as i32).is_some_and(|c| !c.reaped)
    }

    /// Whether `arg` names a child this program already waited for: a `kill` to it is a wall, because the pid
    /// may belong to another process by now (spec §12.3).
    pub fn reaped_child(&self, arg: u64) -> bool {
        self.children.get(arg as u32 as i32).is_some_and(|c| c.reaped)
    }

    /// Record only: start the child a non-SETEXEC `posix_spawn` asks for, on the host, and answer the call. The
    /// call is read out of guest memory by `read_exec_call` (the same parse exec uses); every wall is decided
    /// before the host `posix_spawn`, and an errno the kernel would give for the call's own arguments is the
    /// outcome, a landmark like any other. The host child gets `POSIX_SPAWN_CLOEXEC_DEFAULT`, so it holds only
    /// the descriptors named below and never retrace's own; its dispositions and mask are the guest's (spec §12.1).
    pub fn spawn_child(&mut self, args: &[u64; 8]) -> Result<SpawnOutcome, Unsupported> {
        let refused = |e: u64| Ok(SpawnOutcome { ret: e, err: true, writes: Vec::new() });
        let call = match self.read_exec_call(retrace_arch::SYS_POSIX_SPAWN, *args) {
            Ok(c) => c,
            Err(ExecRefusal::Errno(e)) => return refused(e),
            Err(ExecRefusal::Wall(m)) => return Err(Unsupported::from_marked(&m).expect("read_exec_call walls are marked")),
        };
        match call.args_refusal.clone() {
            Some(ExecRefusal::Errno(e)) => return refused(e),
            Some(ExecRefusal::Wall(m)) => return Err(Unsupported::from_marked(&m).expect("read_exec_call walls are marked")),
            None => {}
        }
        let plan = call.spawn.clone().expect("a posix_spawn call carries a plan");
        // A SIGCHLD handler would have to run when the child exits, which is an asynchronous signal at a point
        // no landmark marks. Refused before anything is started.
        let chld = self.sigtable.action(retrace_arch::SIGCHLD);
        if matches!(chld.disp, Disposition::Handler(_)) {
            return Err(wall("posix_spawn of a child process while a SIGCHLD handler is installed (syscall 244)"));
        }
        // Natively `wait4` answers ECHILD once the child exits when SIGCHLD is ignored or SA_NOCLDWAIT is set: the
        // kernel reaps it. Here the host's SIGCHLD is the default, so the status would come back instead.
        if chld.disp == Disposition::Ign || chld.flags & SA_NOCLDWAIT != 0 {
            return Err(wall("posix_spawn of a child process while SIGCHLD is ignored or SA_NOCLDWAIT is set: the kernel would reap the child itself (syscall 244)"));
        }
        if plan.binpref.0 != 0 {
            return Err(wall(format!("posix_spawn of a child process with a binary preference (cputype {:#x}) (syscall 244)",
                plan.binpref.0)));
        }
        let mut host = HostSpawn::new();
        if let Some(errno) = self.host_actions(&mut host, &plan)? { return refused(errno); }
        // The child's dispositions are the guest's: SETSIGDEF for every signal it does not ignore, plus the ones
        // the program asked for; a signal the guest ignores that retrace's own process does not is ignored on
        // retrace's process for the length of the host call (retrace's core is single-threaded).
        let mut sigdef: libc::sigset_t = 0;
        let mut temp_ign = Vec::new();
        for sig in 1..=31u64 {
            if UNSETTABLE.contains(&sig) { continue; }
            let bit = 1u32 << (sig - 1);
            let guest_ignores = self.sigtable.action(sig).disp == Disposition::Ign && plan.sigdefault & bit == 0;
            if !guest_ignores { sigdef |= bit; }
            else if !host_ignores(sig as libc::c_int) { temp_ign.push(sig as libc::c_int); }
        }
        let mask = plan.sigmask.unwrap_or_else(|| self.threads.mask_of(self.threads.current()))
            & !((1u32 << 8) | (1 << 16));
        let mut flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT | libc::POSIX_SPAWN_SETSIGDEF | libc::POSIX_SPAWN_SETSIGMASK;
        // SAFETY: attr was initialised; the sets are plain integers on this platform.
        unsafe {
            libc::posix_spawnattr_setsigdefault(&mut host.attr, &sigdef);
            libc::posix_spawnattr_setsigmask(&mut host.attr, &mask);
            if plan.flags & retrace_arch::POSIX_SPAWN_SETPGROUP != 0 {
                flags |= libc::POSIX_SPAWN_SETPGROUP;
                libc::posix_spawnattr_setpgroup(&mut host.attr, plan.pgroup);
            }
            libc::posix_spawnattr_setflags(&mut host.attr, flags as libc::c_short);
        }
        let cstr = |v: &[u8]| CString::new(v.to_vec()).expect("a guest string read to its NUL has none inside");
        let path = cstr(&call.path);
        let argv: Vec<CString> = call.argv.iter().map(|s| cstr(s)).collect();
        let envp: Vec<CString> = call.envp.iter().map(|s| cstr(s)).collect();
        let mut argp: Vec<*mut libc::c_char> = argv.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
        argp.push(std::ptr::null_mut());
        let mut envp_p: Vec<*mut libc::c_char> = envp.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
        envp_p.push(std::ptr::null_mut());
        let restore = ignore_temporarily(&temp_ign);
        let mut pid: libc::pid_t = 0;
        let t0 = host_ticks();
        // SAFETY: every pointer is a live NUL-terminated string or a null-terminated array of them.
        let rc = unsafe { libc::posix_spawn(&mut pid, path.as_ptr(), &host.fa, &host.attr, argp.as_ptr(), envp_p.as_ptr()) };
        self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
        drop(restore);
        if rc != 0 { return refused(rc as u64); }
        if args[0] == 0 { return Ok(SpawnOutcome { ret: 0, err: false, writes: Vec::new() }); }
        // The kernel stores the pid through `*pid`: a recorded write, which replay applies.
        if !self.prepare_reply(args[0], 4) { return refused(retrace_arch::EFAULT); }
        let bytes = (pid as u32).to_le_bytes();
        self.write_va_committing(args[0], &bytes)
            .map_err(|m| wall(format!("posix_spawn: the pid slot at {:#x}, which prepare_reply passed: {m} (syscall 244)", args[0])))?;
        let mut writes = Vec::new();
        let mut done = 0;
        while done < bytes.len() {
            let a = args[0] + done as u64;
            let n = (((a | (GRANULE as u64 - 1)) + 1 - a) as usize).min(bytes.len() - done);
            let ipa = self.va_to_ipa(a).expect("write_va_committing just translated it");
            writes.push(Region { ipa, bytes: bytes[done..done + n].to_vec() });
            done += n;
        }
        Ok(SpawnOutcome { ret: 0, err: false, writes })
    }

    /// The host half of a child spawn's file actions (record only): the standard descriptors the guest still has
    /// open (console, or redirected to a file or pipe: the child gets the host descriptor behind it; a closed one is
    /// not inherited), then the program's own actions, each with its guest descriptors translated to host ones.
    /// `Ok(Some(errno))` is a descriptor value the kernel's action calls refuse (EBADF for a bad one), which the
    /// program is answered as the spawn's own errno; never a panic, the values are the guest's.
    fn host_actions(&self, host: &mut HostSpawn, plan: &SpawnPlan) -> Result<Option<u64>, Unsupported> {
        let fa = &mut host.fa;
        let no_host = |what: &str, fd: u32| wall(format!(
            "posix_spawn of a child process with guest descriptor {fd} {what}, which has no host descriptor to give it (syscall 244)"));
        // Give the child host descriptor `h` as its descriptor `to`. Darwin's `dup2(fd, fd)` keeps the descriptor
        // across exec, so an identity mapping is an inherit.
        let put = |fa: &mut libc::posix_spawn_file_actions_t, h: i32, to: i32| {
            // SAFETY: the file actions were initialised.
            unsafe { if h == to { posix_spawn_file_actions_addinherit_np(fa, to) }
                     else { libc::posix_spawn_file_actions_adddup2(fa, h, to) } }
        };
        // The host descriptor an action's source names: a descriptor an earlier action made is the child's own
        // number; any other is the guest's, through its host mapping.
        let source = |made: &BTreeSet<u32>, fd: u32, what: &str| -> Result<i32, Unsupported> {
            if made.contains(&fd) { Ok(fd as i32) } else { self.fds.host(u64::from(fd)).ok_or_else(|| no_host(what, fd)) }
        };
        // The standard descriptors: the child holds what the guest holds there (never retrace's own 0, 1, 2
        // under a guest that closed or redirected them).
        for n in 0..3u32 {
            if !self.fds.is_open(u64::from(n)) { continue; }
            let h = self.fds.host(u64::from(n)).ok_or_else(|| no_host("(a standard descriptor)", n))?;
            let rc = put(fa, h, n as i32);
            if rc != 0 { return Ok(Some(rc as u64)); }
        }
        // Descriptors an action has already made in the child: later actions name them by their child number.
        let mut made: BTreeSet<u32> = (0..3u32).filter(|&n| self.fds.is_open(u64::from(n))).collect();
        for a in &plan.actions {
            match a {
                FileAction::Dup2 { from, to } => {
                    let h = source(&made, *from, "named by a dup2 action")?;
                    let rc = put(fa, h, *to as i32);
                    if rc != 0 { return Ok(Some(rc as u64)); }
                    made.insert(*to);
                }
                FileAction::Inherit { fd } => {
                    let h = source(&made, *fd, "named by an inherit action")?;
                    let rc = put(fa, h, *fd as i32);
                    if rc != 0 { return Ok(Some(rc as u64)); }
                    made.insert(*fd);
                }
                FileAction::Open { fd, path, oflag, mode } => {
                    let c = cstr_of(path);
                    // SAFETY: initialised actions and a NUL-terminated path.
                    let rc = unsafe { libc::posix_spawn_file_actions_addopen(fa, *fd as i32, c.as_ptr(), *oflag, *mode as libc::mode_t) };
                    if rc != 0 { return Ok(Some(rc as u64)); }
                    made.insert(*fd);
                }
                FileAction::Close { fd } => {
                    if made.remove(fd) {
                        // SAFETY: initialised actions.
                        let rc = unsafe { libc::posix_spawn_file_actions_addclose(fa, *fd as i32) };
                        if rc != 0 { return Ok(Some(rc as u64)); }
                    } else if !self.fds.is_open(u64::from(*fd)) {
                        return Err(wall(format!(
                            "posix_spawn of a child process with a close action on descriptor {fd}, which the guest does not have open (syscall 244)")));
                    }
                    // A descriptor the guest holds but the child does not (CLOEXEC_DEFAULT) is already closed there.
                }
                FileAction::Chdir { path } => {
                    let c = cstr_of(path);
                    // SAFETY: initialised actions and a NUL-terminated path.
                    let rc = unsafe { posix_spawn_file_actions_addchdir_np(fa, c.as_ptr()) };
                    if rc != 0 { return Ok(Some(rc as u64)); }
                }
                FileAction::Fchdir { fd } => {
                    let h = source(&made, *fd, "named by an fchdir action")?;
                    // SAFETY: initialised actions.
                    let rc = unsafe { posix_spawn_file_actions_addfchdir_np(fa, h) };
                    if rc != 0 { return Ok(Some(rc as u64)); }
                }
            }
        }
        Ok(None)
    }

    /// Both sides, after a spawn that started a child (`pid` is what the program's `*pid` now holds): learn the
    /// child. The call is read out of guest memory again, so replay needs nothing recorded but the pid's write.
    pub fn note_spawn(&mut self, args: &[u64; 8], pid: Option<i32>) -> Result<(), Unsupported> {
        let call = self.read_exec_call(retrace_arch::SYS_POSIX_SPAWN, *args).map_err(|e| wall(format!(
            "posix_spawn: replay cannot read the call the recording started a child with ({e:?}), so replay diverged before this landmark (syscall 244)")))?;
        let plan = call.spawn.expect("a posix_spawn call carries a plan");
        let Some(pid) = pid else { return Ok(()) };
        // Task 2 marks the pipe ends among `fds` external here (`self.gkq.mark_external(fd)`). `fds` includes an
        // inherited 0, 1 or 2 slot that is a guest pipe end (a guest that `dup2`d a pipe over its stdout).
        // Known limits: a NULL `*pid` leaves the child untracked, and a source host fd that equals a child number
        // an earlier action made is not told apart.
        self.children.add(Child { pid, reaped: false, fds: held_fds(&self.fds, &plan) });
        Ok(())
    }
}

fn cstr_of(v: &[u8]) -> CString { CString::new(v.to_vec()).expect("a guest path read to its NUL has none inside") }

/// Does retrace's own process ignore `sig` right now?
fn host_ignores(sig: libc::c_int) -> bool {
    // SAFETY: a null new action only reads the current one.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &mut old) == 0 && old.sa_sigaction == libc::SIG_IGN
    }
}

/// Ignore `sigs` on retrace's process until the guard drops, which restores each one's old action.
struct IgnoreGuard(Vec<(libc::c_int, libc::sigaction)>);

fn ignore_temporarily(sigs: &[libc::c_int]) -> IgnoreGuard {
    let mut saved = Vec::new();
    for &sig in sigs {
        // SAFETY: sigaction with a zeroed-then-set action; the old one is saved to restore.
        unsafe {
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = libc::SIG_IGN;
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(sig, &new, &mut old) == 0 { saved.push((sig, old)); }
        }
    }
    IgnoreGuard(saved)
}

impl Drop for IgnoreGuard {
    fn drop(&mut self) {
        for (sig, old) in &self.0 {
            // SAFETY: restores the action the guard replaced.
            unsafe { libc::sigaction(*sig, old, std::ptr::null_mut()); }
        }
    }
}
