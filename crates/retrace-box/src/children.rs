//! M63 t1 (spec §6a, §6c, §12): a recorded program starts a child process. The child is outside the world,
//! like a file: it runs natively and unrecorded, retrace starts it on record only, and replay starts nothing.
//! The spawn, the `wait4` of it and the `kill` of it are ordinary `Event::Syscall` landmarks whose results are
//! recorded; `note_spawn` is the one method both sides run to learn the child.
use super::*;
use exec::{ExecRefusal, FileAction, SpawnPlan};
use std::collections::BTreeSet;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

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

/// `SA_NOCLDWAIT` (sys/signal.h).
const SA_NOCLDWAIT: u32 = 0x20;

/// `SIGKILL` and `SIGSTOP`: neither can be caught, ignored or masked, so neither goes in a spawn's sets.
pub(crate) const UNSETTABLE: [u64; 2] = [9, 17];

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

    /// Whether the program holds a child it has not waited for.
    pub fn has_live_child(&self) -> bool { self.children.list.iter().any(|c| !c.reaped) }

    /// Record only: the wall for a `sigaction(SIGCHLD)` that installs a handler, `SIG_IGN` or `SA_NOCLDWAIT`
    /// while a child is unreaped. The spawn-time check cannot see this order; natively the handler would run or
    /// the kernel would reap the child, and retrace's own SIGCHLD stays at its default. Decided from box state
    /// before the action is set, so the recording ends before any append and replay needs no mirror.
    pub fn sigchld_action_wall(&self, sig: u64, new: &SigAction) -> Option<Unsupported> {
        if sig != retrace_arch::SIGCHLD || !self.has_live_child() { return None; }
        if matches!(new.disp, Disposition::Handler(_)) || new.disp == Disposition::Ign || new.flags & SA_NOCLDWAIT != 0 {
            return Some(wall("sigaction(SIGCHLD) installing a handler, SIG_IGN or SA_NOCLDWAIT while a child process this \
                              program started is unreaped: the handler would run, or the kernel would reap the child, \
                              and retrace does not deliver the host's SIGCHLD (syscall 46)"));
        }
        None
    }

    /// M66 (R-a3-sleep): does the program hold a connection to another program, or a listener one may connect to (`GuestKqueues::holds_outside_connection`)?
    pub(crate) fn has_outside_connection(&self) -> bool { self.gkq.holds_outside_connection() }

    /// M63 final I1, M66 (R-a3-sleep), record only: an idle jump of the synthetic clock costs no host time, but a live child
    /// runs in real time, and so does a program that holds a connection to another program (or a listener one may connect to, that is, one
    /// its own clients did not), so a
    /// guest timeout around either (a `WNOHANG` poll with a sleep, `wait-timeout`, a non-blocking read polled between sleeps against a
    /// budget on the program's own clock) would give the other side far less time than natively: charpente's `switchover` polled a
    /// node that answered after the 30 s of its budget had gone by in two seconds. While a child is unreaped or such a descriptor is
    /// open, sleep the host for the jumped duration (24 MHz ticks). The jump itself is unchanged, nothing new is recorded, replay never
    /// sleeps (`stall` is set by record alone), and the sleep is not added to `host_clock`.
    ///
    /// The same while the program holds a shared mapping of a file this user can write (shared.rs): another of their programs
    /// may be about to store what this one waits for.
    ///
    /// The stall watch needs no restart for it: the sleep happens inside `schedule_after_block`, whose pick ends in
    /// `stall_switched_in`, so the watch starts again after the host time spent here, and no thread is running while the box waits.
    pub(crate) fn sleep_real_time_for_jump(&self, jump_ticks: u64) {
        if self.stall.is_none() || !(self.has_live_child() || self.has_outside_connection() || self.shares_files_others_change()) || jump_ticks == 0 { return; }
        // A wrapped (huge) difference is not a jump; the clock never moves backwards.
        if jump_ticks > (1 << 62) { return; }
        let ticks = u128::from(jump_ticks) * 1_000_000_000 / u128::from(stall::TICKS_PER_SEC);
        std::thread::sleep(std::time::Duration::from_nanos(ticks.min(u128::from(u64::MAX)) as u64));
    }

    /// M63 final I2, record only: after a forwarded call that can wait on a child (`wait4`, a call on a pipe end a
    /// child holds), restart the stall watch, so the host time spent waiting for the child is not a thread
    /// "running" without blocking. Final review: the same for a forwarded call on a connection to a program outside
    /// this one, or on a listener (an `accept` that waits on the host for one), which block on the host as a
    /// child's pipe does.
    pub fn note_child_wait(&mut self, num: u64, args: &[u64; 8]) {
        let wait4 = num == retrace_arch::SYS_WAIT4 || num == retrace_arch::SYS_WAIT4_NOCANCEL;
        let fd = args[0] as u32 as u64;
        if wait4 || (self.has_live_child() && self.gkq.is_external(fd)) || self.gkq.is_outside(fd) || self.gkq.listener_of(fd).is_some() {
            self.stall_switched_in();
        }
    }

    /// Restart the stall watch after `forward_poll_external` (final I2).
    pub fn note_child_poll(&mut self) { self.stall_switched_in(); }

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
        // Only an errno is a native child's too: the start-stack wall is exec's own limit (a child's ARG_MAX is 1 MiB).
        if let Some(ExecRefusal::Errno(e)) = call.args_refusal.clone() { return refused(e); }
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
        // M63 t2: descriptors the child would hold that the model cannot follow past the spawn, refused before
        // anything is started (a wall after the host spawn would leave the child running).
        for fd in held_fds(&self.fds, &plan) {
            let fd = u64::from(fd);
            // M65: a listener or an end of a TCP connection inside the program is the model's, and what the child
            // does with it (accept, read, write, close) would never reach the model. An end connected to a program
            // outside this one is not (the model keeps nothing for it), so it passes. Before the socket-pair check:
            // an in-program TCP end is a socket end too.
            if self.gkq.listener_of(fd).is_some() {
                return Err(wall(format!("posix_spawn of a child process that receives descriptor {fd}, a listening socket: \
                                         the connections the child accepts from it would not reach the model (syscall 244)")));
            }
            if self.gkq.io_end(fd).is_some_and(|e| e.tcp && !e.external) {
                return Err(wall(format!("posix_spawn of a child process that receives descriptor {fd}, an end of a TCP connection \
                                         inside the program: what the child reads or writes on it would not reach the model's \
                                         byte count (syscall 244)")));
            }
            if self.gkq.sock_state(fd).is_some() {
                return Err(wall(format!("posix_spawn of a child process that receives descriptor {fd}, an end of a socket pair: \
                                         what the child writes to it would not reach the model's byte count (syscall 244)")));
            }
            if self.gkq.pipe_watched(fd) {
                return Err(wall(format!("posix_spawn of a child process that receives pipe descriptor {fd}, which a kqueue \
                                         already watches: kevent on a child's pipe is not modelled (syscall 244)")));
            }
        }
        // M63 final M6: the pid slot is checked before anything starts, so a bad one never leaves a running child
        // the model did not learn (and whose pipes would never become external).
        if args[0] != 0 && !self.prepare_reply(args[0], 4) { return refused(retrace_arch::EFAULT); }
        let mut host = HostSpawn::new();
        if let Some(errno) = self.host_actions(&mut host, &plan)? { return refused(errno); }
        // The child's dispositions are the guest's: SETSIGDEF for every signal it does not ignore, plus the ones
        // the program asked for; a signal the guest ignores that retrace's own process does not is ignored on
        // retrace's process for the length of the host call (retrace's core is single-threaded).
        let sigs = self.spawn_signals(&plan);
        let (sigdef, temp_ign, mask) = (sigs.sigdef, sigs.temp_ign.clone(), sigs.mask);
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
        // M63b: a child the rule records starts under a child recorder (retrace's own binary, `record --child`),
        // everything else about the host spawn unchanged; any other child is M63's native one.
        let mut launch = self.child_launch(&call, &plan, &sigs);
        let envp: Vec<CString> = call.envp.iter().map(|s| cstr(s)).collect();
        let mut envp_p: Vec<*mut libc::c_char> = envp.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
        envp_p.push(std::ptr::null_mut());
        let mut pid: libc::pid_t = 0;
        let mut rc;
        loop {
            let started = launch.as_ref().and_then(|l| l.as_ref().ok());
            let path = match started { Some(l) => cstr(l.exe.as_os_str().as_bytes()), None => cstr(&call.path) };
            let argv: Vec<CString> = match started {
                Some(l) => l.argv.iter().map(|s| cstr(s)).collect(),
                None => call.argv.iter().map(|s| cstr(s)).collect(),
            };
            let mut argp: Vec<*mut libc::c_char> = argv.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
            argp.push(std::ptr::null_mut());
            let restore = ignore_temporarily(&temp_ign);
            let t0 = host_ticks();
            // SAFETY: every pointer is a live NUL-terminated string or a null-terminated array of them.
            rc = unsafe { libc::posix_spawn(&mut pid, path.as_ptr(), &host.fa, &host.attr, argp.as_ptr(), envp_p.as_ptr()) };
            self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
            drop(restore);
            // M63b final M6: the child recorder could not be started, so the program's own spawn runs as M63's
            // native one, and behaves as it would without `--children`.
            if rc != 0 && started.is_some() { launch = Some(Err("exe")); continue; }
            break;
        }
        if rc != 0 { return refused(rc as u64); }
        self.note_child_launch(pid, launch.as_ref().map(|l| l.as_ref().map_err(|r| *r)), &call, &plan);
        if args[0] == 0 { return Ok(SpawnOutcome { ret: 0, err: false, writes: Vec::new() }); }
        // The kernel stores the pid through `*pid`: a recorded write, which replay applies.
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
        let mut std_map: Vec<(i32, i32)> = Vec::new();
        for n in 0..3u32 {
            if !self.fds.is_open(u64::from(n)) { continue; }
            let h = self.fds.host(u64::from(n)).ok_or_else(|| no_host("(a standard descriptor)", n))?;
            std_map.push((h, n as i32));
        }
        // M63 final M5: a guest whose standard slots sit on each other's host descriptors (stdout and stderr
        // swapped) would have a plain 0, 1, 2 sequence of dup2s overwrite a source before it is read. Then every
        // slot goes through a temporary descriptor above all the sources, closed again afterwards.
        if std_map.iter().any(|&(h, n)| h < 3 && h != n) {
            let base = std_map.iter().map(|&(h, _)| h).max().unwrap_or(0).max(255) + 1;
            for &(h, n) in &std_map {
                // SAFETY: the file actions were initialised.
                let rc = unsafe { libc::posix_spawn_file_actions_adddup2(fa, h, base + n) };
                if rc != 0 { return Ok(Some(rc as u64)); }
            }
            for &(_, n) in &std_map {
                // SAFETY: as above.
                let rc = unsafe { libc::posix_spawn_file_actions_adddup2(fa, base + n, n) };
                if rc != 0 { return Ok(Some(rc as u64)); }
                // SAFETY: as above.
                let rc = unsafe { libc::posix_spawn_file_actions_addclose(fa, base + n) };
                if rc != 0 { return Ok(Some(rc as u64)); }
            }
        } else {
            for &(h, n) in &std_map {
                let rc = put(fa, h, n);
                if rc != 0 { return Ok(Some(rc as u64)); }
            }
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
        // M63 t2: every guest pipe end the child holds makes its whole pipe external (both ends), so the model
        // stops counting it: the child's bytes never pass through a guest call. `fds` includes an inherited 0, 1
        // or 2 slot that is a guest pipe end (a guest that `dup2`d a pipe over its stdout). Both sides run this,
        // so replay's model matches record's with nothing recorded.
        // Known limits: a NULL `*pid` leaves the child untracked, and a source host fd
        // that equals a child number an earlier action made is not told apart.
        let held = held_fds(&self.fds, &plan);
        for &fd in &held {
            self.gkq.mark_external(u64::from(fd)).map_err(|m| Unsupported::from_marked(&m).unwrap_or_else(|| wall(m)))?;
        }
        let Some(pid) = pid else { return Ok(()) };
        self.children.add(Child { pid, reaped: false, fds: held });
        Ok(())
    }
}

fn cstr_of(v: &[u8]) -> CString { CString::new(v.to_vec()).expect("a guest path read to its NUL has none inside") }

/// Does retrace's own process ignore `sig` right now?
pub(crate) fn host_ignores(sig: libc::c_int) -> bool {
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

// ---- M63 t2: poll, select and pselect over a pipe a child holds ----

/// A poll-family call that has an external end in its set, parsed.
enum ExtCall {
    /// `poll`: the array at `va` as the guest passed it, and the timeout in ms.
    Poll { va: u64, raw: Vec<u8>, timeout_ms: i32 },
    /// `select`/`pselect`: `nfds`, the guest VAs of the three sets (0 for NULL), the read and write sets as
    /// passed, and the timeout struct's 16 bytes (None for NULL).
    Select { nfds: usize, vas: [u64; 3], rset: Vec<u8>, wset: Vec<u8>, timeout: Option<[u8; 16]> },
}

/// A host descriptor no process has open, so a closed guest descriptor in a `poll` array answers `POLLNVAL`.
const NO_SUCH_HOST_FD: i32 = 1 << 20;
/// `FD_SETSIZE`: the host's `select` takes descriptors below it.
const FD_SETSIZE: usize = 1024;

impl Box_ {
    /// M63 §6b: is this `poll`, `select` or `pselect` one whose set holds an end of a pipe a child holds and **no socket**? Both
    /// sides ask it with the call's `(num, args)` and the box state they share, so they agree; a call whose arguments cannot be read, or
    /// whose set has no such end, is not external, and neither is one whose set holds a socket (`GuestKqueues::is_socket`: a connection
    /// to another program, a listener, an end of a pair inside the program), a child's pipe ends in it included (M66). `guest_poll`
    /// answers those, EFAULT and all: it asks the host, without waiting, for the descriptors only the host can answer, and parks the call
    /// as any other when nothing is ready, where forwarding it whole would freeze every other thread for its wait. Makes the reply's
    /// pages present on the way (`prepare_reply`), as record and replay both need before the reply is written. A set that mixes a child's
    /// pipe end with a guest kqueue, which has no host descriptor, is a wall by value.
    pub fn poll_is_external(&mut self, num: u64, args: &[u64; 8]) -> Result<bool, String> {
        Ok(self.parse_external_poll(num, args)?.is_some())
    }

    fn parse_external_poll(&mut self, num: u64, args: &[u64; 8]) -> Result<Option<ExtCall>, String> {
        let name = retrace_arch::syscall_display(num);
        let wall = |why: String| retrace_arch::wall(WallCategory::ProcessCreation, format!("{name} {why}"));
        let is_poll = matches!(num, retrace_arch::SYS_POLL | retrace_arch::SYS_POLL_NOCANCEL);
        let call = if is_poll {
            let (va, nfds, ms) = (args[0], args[1] as u32, args[2] as u32 as i32);
            // The longest array M53 reads; a longer one is M53's wall.
            if nfds > 4096 { return Ok(None); }
            let len = nfds as usize * 8;
            let raw = if len == 0 { vec![] } else { match self.read_va_checked(va, len) { Some(b) => b, None => return Ok(None) } };
            let named = |p: &dyn Fn(u64) -> bool| raw.chunks_exact(8).any(|e| {
                let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
                fd >= 0 && p(fd as u64)
            });
            if !named(&|fd| self.gkq.is_external(fd)) || named(&|fd| self.gkq.is_socket(fd)) { return Ok(None); }
            if len > 0 && !self.prepare_reply(va, len) { return Ok(None); }
            ExtCall::Poll { va, raw, timeout_ms: ms }
        } else {
            let nfds = args[0] as u32 as i32;
            if !(0..=FD_SETSIZE as i32).contains(&nfds) { return Ok(None); }
            let nfds = nfds as usize;
            let len = nfds.div_ceil(32) * 4;
            let mut sets: [Vec<u8>; 3] = Default::default();
            for (i, set) in sets.iter_mut().enumerate() {
                if args[1 + i] == 0 { continue; }
                *set = match self.read_va_checked(args[1 + i], len) { Some(b) => b, None => return Ok(None) };
            }
            let in_set = |fd: usize| Self::set_has(&sets[0], fd) || Self::set_has(&sets[1], fd);
            if !(0..nfds).any(|fd| in_set(fd) && self.gkq.is_external(fd as u64))
                || (0..nfds).any(|fd| in_set(fd) && self.gkq.is_socket(fd as u64)) { return Ok(None); }
            let timeout = if args[4] == 0 { None } else {
                match self.read_va_checked(args[4], 16) { Some(t) => Some(<[u8; 16]>::try_from(&t[..]).unwrap()), None => return Ok(None) }
            };
            for i in 0..3 {
                if args[1 + i] != 0 && len > 0 && !self.prepare_reply(args[1 + i], len) { return Ok(None); }
            }
            if matches!(num, retrace_arch::SYS_PSELECT | retrace_arch::SYS_PSELECT_NOCANCEL) && args[5] != 0 {
                return Err(wall(format!("with a signal mask at {:#x}, over a pipe a child holds: swapping the mask for \
                                         the wait is not modelled", args[5])));
            }
            let [rset, wset, _] = sets;
            ExtCall::Select { nfds, vas: [args[1], args[2], args[3]], rset, wset, timeout }
        };
        // Every descriptor in the set needs a host descriptor to be forwarded; a guest kqueue has none.
        let fds: Vec<u64> = match &call {
            ExtCall::Poll { raw, .. } => raw.chunks_exact(8)
                .map(|e| i32::from_le_bytes(e[..4].try_into().unwrap()))
                .filter(|&fd| fd >= 0).map(|fd| fd as u64).collect(),
            ExtCall::Select { nfds, rset, wset, .. } => (0..*nfds)
                .filter(|&fd| Self::set_has(rset, fd) || Self::set_has(wset, fd)).map(|fd| fd as u64).collect(),
        };
        for fd in fds {
            if !self.fds.is_open(fd) { continue; }
            // Decided from the model alone, so replay decides alike (it has no host descriptors); a descriptor the
            // model does not know that has no host one either is refused by `forward_poll_external`, record only.
            // M66: a set with a socket in it is not forwarded, so none is here.
            if matches!(self.gkq.kind_of(fd), gkq::FdKind::Kqueue) {
                return Err(wall(format!("with fd {fd} in a set that holds an end of a pipe a child holds: {fd} is a \
                                         guest kqueue, which has no host descriptor, so the set cannot be one host call")));
            }
        }
        Ok(Some(call))
    }

    /// M63 §6b (record): `poll`, `select` or `pselect` whose set holds an end of a pipe a child holds, forwarded as
    /// **one host call** with every descriptor translated to its host descriptor, the host's answer rewritten in
    /// guest numbering. `None` when the set has no external end (M53's model answers it). The answer is written
    /// into guest memory here, and returned as the writes the landmark records: replay applies them with
    /// `apply_and_return` and calls no host poll (symmetry rule 1: it decides external-or-not by
    /// `poll_is_external`, from the same box state). The call may wait for the child for real, which blocks the
    /// whole recorder: no other guest thread runs meanwhile (spec §6c).
    pub fn forward_poll_external(&mut self, num: u64, args: &[u64; 8]) -> Result<Option<(u64, bool, Vec<Region>)>, String> {
        let Some(call) = self.parse_external_poll(num, args)? else { return Ok(None) };
        // The pipe's other end may be a grandchild's, so that no child lives and `shared_before` has not written the stores out.
        self.shared_before_wait(None).map_err(|u| u.marked())?;
        let name = retrace_arch::syscall_display(num);
        let wall = |why: String| retrace_arch::wall(WallCategory::ProcessCreation, format!("{name} {why}"));
        let mut writes: Vec<(u64, Vec<u8>)> = Vec::new();
        let open_without_host = match &call {
            ExtCall::Poll { raw, .. } => raw.chunks_exact(8).map(|e| i32::from_le_bytes(e[..4].try_into().unwrap()))
                .find(|&fd| fd >= 0 && self.fds.is_open(fd as u64) && self.fds.host(fd as u64).is_none()),
            ExtCall::Select { nfds, rset, wset, .. } => (0..*nfds)
                .find(|&fd| (Self::set_has(rset, fd) || Self::set_has(wset, fd)) && self.fds.is_open(fd as u64)
                    && self.fds.host(fd as u64).is_none()).map(|fd| fd as i32),
        };
        if let Some(fd) = open_without_host {
            return Err(wall(format!("with fd {fd} in a set that holds an end of a pipe a child holds: {fd} has no host \
                                     descriptor to forward, so the set cannot be one host call")));
        }
        let t0 = host_ticks();
        let (ret, err) = match &call {
            ExtCall::Poll { va, raw, timeout_ms } => {
                let mut host = raw.clone();
                for e in host.chunks_exact_mut(8) {
                    let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
                    let h = if fd < 0 { fd } else { self.fds.host(fd as u64).unwrap_or(NO_SUCH_HOST_FD) };
                    e[..4].copy_from_slice(&h.to_le_bytes());
                }
                // SAFETY: `host` is retrace's own buffer of `raw.len() / 8` pollfds, alive for the call.
                let (r, _, e) = unsafe { host_svc(num, [host.as_mut_ptr() as u64, (raw.len() / 8) as u64, *timeout_ms as i64 as u64, 0, 0, 0, 0, 0]) };
                if !e && !raw.is_empty() {
                    let mut out = raw.clone();
                    for (o, h) in out.chunks_exact_mut(8).zip(host.chunks_exact(8)) { o[6..8].copy_from_slice(&h[6..8]); }
                    writes.push((*va, out));
                }
                (r, e)
            }
            ExtCall::Select { nfds, vas, rset, wset, timeout } => {
                // A closed descriptor in a set is EBADF, the sets untouched (the kernel's answer; the host would
                // see the guest's number).
                if (0..*nfds).any(|fd| (Self::set_has(rset, fd) || Self::set_has(wset, fd)) && !self.fds.is_open(fd as u64)) {
                    (9, true)
                } else {
                    let len = nfds.div_ceil(32) * 4;
                    let mut hr = [0u8; FD_SETSIZE / 8];
                    let mut hw = [0u8; FD_SETSIZE / 8];
                    let mut hn = 0usize;
                    let mut map: Vec<(usize, usize)> = Vec::new();
                    for fd in 0..*nfds {
                        let (inr, inw) = (Self::set_has(rset, fd), Self::set_has(wset, fd));
                        if !inr && !inw { continue; }
                        let h = self.fds.host(fd as u64).expect("an open descriptor in the set has a host one") as usize;
                        if h >= FD_SETSIZE {
                            return Err(wall(format!("with fd {fd}, host descriptor {h}: the host's select takes descriptors below {FD_SETSIZE}")));
                        }
                        if inr { hr[h / 8] |= 1 << (h % 8); }
                        if inw { hw[h / 8] |= 1 << (h % 8); }
                        hn = hn.max(h + 1);
                        map.push((fd, h));
                    }
                    let mut tv = timeout.unwrap_or([0; 16]);
                    let p = |va: u64, buf: &mut [u8; FD_SETSIZE / 8]| if va == 0 { 0 } else { buf.as_mut_ptr() as u64 };
                    let tvp = if timeout.is_some() { tv.as_mut_ptr() as u64 } else { 0 };
                    // SAFETY: the sets and the timeout are retrace's own buffers, alive for the call.
                    let (r, _, e) = unsafe { host_svc(num, [hn as u64, p(vas[0], &mut hr), p(vas[1], &mut hw), 0, tvp, 0, 0, 0]) };
                    if !e {
                        let mut rout = vec![0u8; len];
                        let mut wout = vec![0u8; len];
                        for &(fd, h) in &map {
                            if Self::set_has(rset, fd) && hr[h / 8] >> (h % 8) & 1 != 0 { rout[fd / 8] |= 1 << (fd % 8); }
                            if Self::set_has(wset, fd) && hw[h / 8] >> (h % 8) & 1 != 0 { wout[fd / 8] |= 1 << (fd % 8); }
                        }
                        for (i, bytes) in [rout, wout, vec![0u8; len]].into_iter().enumerate() {
                            if vas[i] != 0 && len > 0 { writes.push((vas[i], bytes)); }
                        }
                    }
                    (r, e)
                }
            }
        };
        self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
        let mut regions = Vec::new();
        for (va, bytes) in &writes {
            self.write_va_committing(*va, bytes).map_err(|m| format!("{name}: reply at {va:#x}: {m}"))?;
            let mut done = 0;
            while done < bytes.len() {
                let a = va + done as u64;
                let ipa = self.va_to_ipa(a).expect("write_va_committing just translated it");
                let n = (((a | (GRANULE as u64 - 1)) + 1 - a) as usize).min(bytes.len() - done);
                regions.push(Region { ipa, bytes: bytes[done..done + n].to_vec() });
                done += n;
            }
        }
        Ok(Some((ret, err, regions)))
    }
}
