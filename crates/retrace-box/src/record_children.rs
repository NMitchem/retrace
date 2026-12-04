//! M63b (spec §6a, §6b, §13): which of a recorded program's children are recorded too, and the command line of
//! the child recorder that starts one. Record only: the configuration and the lists below are on `Box_` beside
//! the stall watch and are in no `BoxState`, and replay never reads them, so a parent's trace and its replay are
//! the same whether or not its children were recorded.
use super::*;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// A recording's children are recorded at most this many, and while their traces total under `MAX_CHILD_BYTES`.
pub const MAX_CHILDREN: usize = 32;
pub const MAX_CHILD_BYTES: u64 = 4 << 30;

/// What `record --children` hands the box: the directory a child's executable must lie under, the stem its
/// children are named from (`<dir>/<stem>`: a child records to `<dir>/.<stem>.child-<pid>.retrace.partial` and
/// writes `<dir>/.<stem>.child-<pid>.status`), and the modes the child recorder inherits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRecording { pub root: PathBuf, pub stem: PathBuf, pub stall_ends: bool, pub fork_ends: bool,
    /// M63c: count the children that would be recorded and run them natively (`record --count-children`).
    pub count_only: bool }

/// A child started under its own recorder, with the paths its recorder writes (its pid substituted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedChild { pub pid: i32, pub program: String, pub trace: PathBuf, pub status: PathBuf,
    /// The program sent this child a non-zero signal while it was alive: its recording is torn on purpose.
    pub killed: bool }

/// A child that runs natively, with the reason: `rule`, `fds`, `signals`, `pgroup`, `cap`, `args`, `exe`, or `skipped` (M63c: it would have been recorded,
/// but the recording only counts).
pub type Unrecorded = (i32, String, &'static str);

/// The record-only child-recording state of a `Box_`.
#[derive(Debug, Default)]
pub(crate) struct ChildRec { cfg: Option<ChildRecording>, recorded: Vec<RecordedChild>, unrecorded: Vec<Unrecorded> }

/// The pieces of a child recorder's command line the rule decided on.
pub(crate) struct Launch { pub exe: PathBuf, pub argv: Vec<Vec<u8>>, program: String, trace: String, status: String }

/// The guest's signal state a spawn gives the child, computed once for the host attributes and for the rule.
pub(crate) struct SigPlan { pub sigdef: libc::sigset_t, pub temp_ign: Vec<libc::c_int>, pub mask: libc::sigset_t, pub ignored: bool }

impl Box_ {
    /// Record: start recording the program's children (`record --children`). Called once, before the run.
    pub fn set_child_recording(&mut self, cfg: ChildRecording) { self.child_rec.cfg = Some(cfg); }

    /// The children this recording started under their own recorders, in spawn order.
    pub fn recorded_children(&self) -> &[RecordedChild] { &self.child_rec.recorded }

    /// Record only: the program sent `sig` to the child `pid` while it was alive (`kill`). A non-zero signal marks
    /// a recorded child, whose recording the signal may end mid-run, as killed by its parent: that is not a gap.
    pub fn note_child_kill(&mut self, pid: u64, sig: u64) {
        if sig == 0 { return; }
        let pid = pid as u32 as i32;
        if let Some(c) = self.child_rec.recorded.iter_mut().find(|c| c.pid == pid) { c.killed = true; }
    }

    /// The children that ran natively although child recording was on: pid, program, reason.
    pub fn unrecorded_children(&self) -> &[Unrecorded] { &self.child_rec.unrecorded }

    /// The dispositions and mask a spawn gives its child: SETSIGDEF for every signal the guest does not ignore
    /// (plus the ones the program asked for), and the spawn's mask or the calling thread's. `ignored` says some
    /// signal stays ignored in the child, and `temp_ign` the ones retrace's own process must ignore for the host
    /// call. `spawn_child` and the child-recording rule both read this, so they cannot disagree.
    pub(crate) fn spawn_signals(&self, plan: &SpawnPlan) -> SigPlan {
        let mut sigdef: libc::sigset_t = 0;
        let mut temp_ign = Vec::new();
        let mut ignored = false;
        for sig in 1..=31u64 {
            if children::UNSETTABLE.contains(&sig) { continue; }
            let bit = 1u32 << (sig - 1);
            let guest_ignores = self.sigtable.action(sig).disp == Disposition::Ign && plan.sigdefault & bit == 0;
            if !guest_ignores { sigdef |= bit; }
            else {
                ignored = true;
                if !children::host_ignores(sig as libc::c_int) { temp_ign.push(sig as libc::c_int); }
            }
        }
        let mask = plan.sigmask.unwrap_or_else(|| self.threads.mask_of(self.threads.current())) & !((1u32 << 8) | (1 << 16));
        SigPlan { sigdef, temp_ign, mask, ignored }
    }

    /// The rule (spec §6a): is this spawn recorded? `None` when child recording is off. `Some(Ok)` is the child
    /// recorder to start; `Some(Err(reason))` a native child, and why. The reasons are checked in this order.
    pub(crate) fn child_launch(&self, call: &ExecCall, plan: &SpawnPlan, sig: &SigPlan) -> Option<Result<Launch, &'static str>> {
        let cfg = self.child_rec.cfg.as_ref()?;
        // 1. The executable, resolved as the host would after the spawn's chdir actions, is a file the child can
        // execute under the root.
        let Some(resolved) = resolve_program(&call.path, plan) else { return Some(Err("rule")) };
        let under_root = std::fs::canonicalize(&resolved).ok().zip(std::fs::canonicalize(&cfg.root).ok())
            .is_some_and(|(p, root)| p.starts_with(&root) && p.is_file());
        if !under_root || !executable(&resolved) { return Some(Err("rule")); }
        // 2. Every descriptor the actions leave the child is 0, 1 or 2: the recorder's guest has no others. The
        // source of a dup2 may be any descriptor the guest holds (a pipe), it lands on one of those.
        let standard = |fd: &u32| *fd <= 2;
        let fds_ok = plan.actions.iter().all(|a| match a {
            FileAction::Dup2 { to, .. } => standard(to),
            FileAction::Inherit { fd } | FileAction::Open { fd, .. } => standard(fd),
            // Closing a standard descriptor would start the recorder with it closed, so its own files would take
            // that number; closing any other is a no-op for a child that holds nothing else.
            FileAction::Close { fd } => !standard(fd),
            FileAction::Chdir { .. } | FileAction::Fchdir { .. } => true,
        });
        if !fds_ok { return Some(Err("fds")); }
        // The same for a standard slot the guest has closed and no action supplies again: natively the child's
        // descriptor is closed (EBADF), the recorder's would be a file of its own.
        let supplied = |n: u32| plan.actions.iter().any(|a| match a {
            FileAction::Dup2 { to: fd, .. } | FileAction::Inherit { fd } | FileAction::Open { fd, .. } => *fd == n,
            _ => false,
        });
        if (0..3u32).any(|n| !self.fds.is_open(u64::from(n)) && !supplied(n)) { return Some(Err("fds")); }
        // 3. The child starts with an empty mask and no ignored signal (the recorder's own start is the default).
        if sig.mask != 0 || sig.ignored { return Some(Err("signals")); }
        // 4. Its own process group would let a budget kill of the runner's group miss the recorder.
        if plan.flags & retrace_arch::POSIX_SPAWN_SETPGROUP != 0 { return Some(Err("pgroup")); }
        // 5. The cap: this recording's children, and their traces' size on disk now.
        let bytes: u64 = self.child_rec.recorded.iter().filter_map(|c| std::fs::metadata(&c.trace).ok()).map(|m| m.len()).sum();
        if self.child_rec.recorded.len() >= MAX_CHILDREN || bytes >= MAX_CHILD_BYTES { return Some(Err("cap")); }
        // 6. The child recorder takes its command line as text: an argument or path that is not UTF-8 runs natively.
        if resolved.to_str().is_none() || call.argv.iter().any(|a| std::str::from_utf8(a).is_err()) { return Some(Err("args")); }
        let Ok(exe) = std::env::current_exe() else { return Some(Err("exe")) };
        if cfg.count_only { return Some(Err("skipped")); }
        let (dir, name) = (cfg.stem.parent().unwrap_or(Path::new("")), cfg.stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let at = |ext: &str| dir.join(format!(".{name}.child-{{pid}}.{ext}")).to_string_lossy().into_owned();
        let (trace, status) = (at("retrace.partial"), at("status"));
        let program = resolved.to_string_lossy().into_owned();
        let argv0 = call.argv.first().cloned().unwrap_or_else(|| call.path.clone());
        let mut argv: Vec<Vec<u8>> = vec![b"retrace".to_vec(), b"record".to_vec(), b"--child".to_vec()];
        if cfg.stall_ends { argv.push(b"--stall-ends".to_vec()); }
        if cfg.fork_ends { argv.push(b"--fork-ends".to_vec()); }
        argv.extend([b"--argv0".to_vec(), argv0, b"--status".to_vec(), status.clone().into_bytes(), b"-o".to_vec(),
            trace.clone().into_bytes(), b"--".to_vec(), resolved.as_os_str().as_bytes().to_vec()]);
        argv.extend(call.argv.iter().skip(1).cloned());
        Some(Ok(Launch { exe, argv, program, trace, status }))
    }

    /// After the host spawn returned `pid`: remember the child (recorded or native) for `record`'s finalisation.
    pub(crate) fn note_child_launch(&mut self, pid: i32, launch: Option<Result<&Launch, &'static str>>, call: &ExecCall, plan: &SpawnPlan) {
        match launch {
            None => {}
            Some(Ok(l)) => {
                let sub = |s: &str| PathBuf::from(s.replace("{pid}", &pid.to_string()));
                self.child_rec.recorded.push(RecordedChild { pid, program: l.program.clone(), trace: sub(&l.trace), status: sub(&l.status), killed: false });
            }
            Some(Err(reason)) => {
                let program = resolve_program(&call.path, plan).map_or_else(|| String::from_utf8_lossy(&call.path).into_owned(),
                    |p| p.to_string_lossy().into_owned());
                if retrace_arch::verbose() {
                    use std::io::Write;
                    let _ = writeln!(std::io::stderr(), "retrace: child {pid} ({program}) runs natively: {reason}");
                }
                self.child_rec.unrecorded.push((pid, program, reason));
            }
        }
    }
}

/// The path the host would exec: the program, made absolute by the working directory after each `chdir` action
/// in order. `None` when it cannot be known without the guest's descriptor table (an `fchdir`).
fn resolve_program(path: &[u8], plan: &SpawnPlan) -> Option<PathBuf> {
    let mut cwd = std::env::current_dir().ok()?;
    for a in &plan.actions {
        match a {
            FileAction::Chdir { path } => cwd = cwd.join(std::ffi::OsStr::from_bytes(path)),
            FileAction::Fchdir { .. } => return None,
            _ => {}
        }
    }
    Some(cwd.join(std::ffi::OsStr::from_bytes(path)))
}

fn executable(p: &Path) -> bool {
    std::ffi::CString::new(p.as_os_str().as_bytes())
        // SAFETY: access(2) on a NUL-terminated path.
        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0)
}
