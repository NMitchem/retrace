//! M66 (D9): how a recording without an ending ends. A recording has none when its recorder stopped at a wall, was
//! killed, or when the program that started the recorded process killed it (a child under `record --children`, which
//! the program ended with `kill`). `debug` and `gdbserver` open every such recording whose records are intact and say
//! which of the three it is; `replay` names a kill in its incomplete-recording line.

use std::path::{Path, PathBuf};

use retrace_core::{DecodedTrace, Outcome};
use retrace_trace::Event;

use crate::json::J;
use crate::recordings::{Recordings, Shared};

/// The pid in a child recording's name and the name it follows: `t.bin.child-12.retrace` is child 12 of `t.bin`, and
/// `t.child-12.child-30.retrace` child 30 of `t.child-12`. `None` for a name with no `.child-<pid>` at its end.
fn child_name(trace: &Path) -> Option<(i32, String)> {
    let base = trace.file_name()?.to_str()?.strip_suffix(".retrace")?;
    let (stem, pid) = base.rsplit_once(".child-")?;
    if stem.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) { return None; }
    Some((pid.parse().ok()?, stem.to_string()))
}

/// Whether the program's `kill` of `sig` ends a process that has installed nothing: SIGKILL, or a signal whose default
/// action ends the process on macOS (signal(3): "terminate process" or "create core image"). A signal that stops the
/// process (SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU) or is discarded by default (SIGCONT, SIGURG, SIGCHLD, SIGIO, SIGWINCH,
/// SIGINFO) kills nothing: a program may pause a process with SIGSTOP and resume it with SIGCONT before it kills it.
/// `retrace_arch::default_action` is the box's model of a guest's own signals, which has only terminate and ignore, so
/// the stopping and continuing ones are named here.
fn terminates(sig: u64) -> bool {
    (1..=31).contains(&sig)
        && !matches!(sig, 17 /* SIGSTOP */ | 18 /* SIGTSTP */ | 19 /* SIGCONT */ | 21 /* SIGTTIN */ | 22 /* SIGTTOU */
            | 23 /* SIGIO */ | 29 /* SIGINFO */)
        && retrace_arch::default_action(sig) == retrace_arch::DefaultAction::Terminate
}

/// The first of `parent`'s landmarks that is a successful `kill` of `pid` by a signal that terminates.
fn kill_landmark(parent: &[Event], pid: i32) -> Option<usize> {
    parent.iter().position(|e| matches!(e,
        Event::Syscall { num, args, err: false, .. }
            if *num == retrace_arch::SYS_KILL && args[0] as u32 as i32 == pid && terminates(args[1])))
}

/// `killed_by_parent` for a recording already decoded. The parent's recording is read through `run`, which holds each recording of a
/// command once: a debugger that has the parent open, or has looked at it, does not read it again.
pub fn killed_given(trace: &Path, own: &DecodedTrace, run: &Shared) -> Option<(PathBuf, usize)> {
    if own.is_complete() { return None; }
    let (pid, stem) = child_name(trace)?;
    // A parent named `X.retrace` has its children `X.child-<pid>.retrace`; one named otherwise (`t.bin`) is its own stem.
    let parent = [format!("{stem}.retrace"), stem].into_iter().map(|n| trace.with_file_name(n)).find(|p| p.is_file())?;
    let decoded = run.borrow_mut().decoded(&parent).ok()?;
    let at = kill_landmark(decoded.events(), pid)?;
    Some((parent, at))
}

/// Whether the program that started `trace`'s process killed it: the parent recording (the name without its last
/// `.child-<pid>`) and the landmark of the parent's first `kill` of that pid with SIGKILL, or with a signal whose
/// default terminates, when `trace` has no ending. `None` when either is missing.
pub fn killed_by_parent(trace: &Path) -> Option<(PathBuf, usize)> {
    killed_given(trace, &DecodedTrace::load(trace).ok()?, &Recordings::shared())
}

/// A recording's file name, as the lines name it.
fn file_name(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

/// How a recording without an ending ends. `landmark` is the landmark count at its last position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The program that started it killed it: the parent's file name and the landmark of its `kill`.
    Killed { parent: String, at: usize, landmark: usize },
    /// It stopped at a wall, whose text (as the incomplete line's "at") is `line`.
    Wall { line: String },
    /// Its process was killed by something outside the run, or its recorder stopped.
    Stopped { landmark: usize },
}

impl Ended {
    /// The text after `ended: ` and after `the recording ends here: `.
    pub fn how(&self) -> String {
        match self {
            Ended::Killed { parent, at, .. } => format!("killed by the program that started it ({parent} at landmark {at})"),
            Ended::Wall { line } => format!("stopped at a wall: {line}"),
            Ended::Stopped { .. } => "it stops without an ending: its process was killed, or its recorder stopped".to_string(),
        }
    }

    /// An `ended` object read back, as `explain` and a parent's list of its children read a recording's summary.
    pub fn from_json(j: &J) -> Option<Ended> {
        use crate::explain::{get_str, get_u64};
        match get_str(j, "kind")? {
            "killed" => Some(Ended::Killed { parent: get_str(j, "parent")?.to_string(), at: get_u64(j, "at")? as usize,
                landmark: get_u64(j, "landmark")? as usize }),
            "wall" => Some(Ended::Wall { line: get_str(j, "line")?.to_string() }),
            "stopped" => Some(Ended::Stopped { landmark: get_u64(j, "landmark")? as usize }),
            _ => None,
        }
    }

    /// The summary's `ended` object.
    pub fn json(&self) -> J {
        match self {
            Ended::Killed { parent, at, landmark } => J::Obj(vec![("kind", J::Str("killed".into())), ("parent", J::Str(parent.clone())),
                ("at", J::UInt(*at as u64)), ("landmark", J::UInt(*landmark as u64))]),
            Ended::Wall { line } => J::Obj(vec![("kind", J::Str("wall".into())), ("line", J::Str(line.clone()))]),
            Ended::Stopped { landmark } => J::Obj(vec![("kind", J::Str("stopped".into())), ("landmark", J::UInt(*landmark as u64))]),
        }
    }
}

/// How a recording ended when replay's last stop was `outcome`, at landmark count `landmark`, given `killed`
/// (`killed_given`'s answer for a recording that has no ending). `None` for a recording that has its ending (an exit,
/// a crash or a fatal signal).
///
/// This is the one decision: `debug`'s summary and stops, the gdbserver's stop and `replay`'s incomplete line all come
/// through here (`replay_killed_at`), so they cannot disagree. A kill the parent's recording shows wins over what replay
/// met at the end: a process killed while it sat in a call nothing would wake ends, in replay, at the deadlock wall
/// (or at nothing), and what ended it was the signal. Without a kill, a wall replay met itself is `Wall`, and anything
/// else is `Stopped`.
pub fn ended_with(outcome: &Outcome, killed: Option<(PathBuf, usize)>, landmark: usize) -> Option<Ended> {
    match outcome {
        Outcome::Exit { .. } | Outcome::Crash { .. } | Outcome::Signal { .. } => None,
        Outcome::Refused(_) | Outcome::Incomplete(_) => Some(match (killed, outcome) {
            (Some((parent, at)), _) => Ended::Killed { parent: file_name(&parent), at, landmark },
            (None, Outcome::Refused(u)) => Ended::Wall { line: retrace_arch::one_line(&u.what) },
            (None, _) => Ended::Stopped { landmark },
        }),
    }
}

/// `replay`'s incomplete-recording line, in place of `landmark <n> (pc <hex>)`, when the program that started `trace`'s
/// process killed it: the text after `it ends at `. Decided by `ended_with`, as `debug` and the gdbserver decide, at the
/// recording's own landmark count. `None` for any other end.
pub fn replay_killed_at(trace: &Path, outcome: &Outcome) -> Option<String> {
    if matches!(outcome, Outcome::Exit { .. } | Outcome::Crash { .. } | Outcome::Signal { .. }) { return None; }
    // Only a recording without an ending gets here, which `replay` reports once and ends on: a second read of it is cheap.
    let landmark = DecodedTrace::load(trace).ok()?.events().len();
    match ended_with(outcome, killed_by_parent(trace), landmark)? {
        Ended::Killed { parent, at, landmark } =>
            Some(format!("landmark {landmark}, where its process was killed by the program that started it ({parent} at landmark {at})")),
        Ended::Wall { .. } | Ended::Stopped { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retrace_trace::{Regs, Writer};

    fn snap() -> Event { Event::Snapshot { regs: Regs { x: [0; 31], pc: 0, sp_el0: 0, cpsr: 0 }, mem: vec![] } }
    fn sys(num: u64, a0: u64, a1: u64, err: bool) -> Event {
        let mut args = [0u64; 8];
        (args[0], args[1]) = (a0, a1);
        Event::Syscall { num, args, ret: 0, ret1: 0, err, writes: vec![], thread: 0, clock: 0, net: None }
    }
    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("retrace-ending-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn write(p: &Path, events: &[Event]) {
        let mut w = Writer::create(p).unwrap();
        for e in events { w.append(e).unwrap(); }
    }

    #[test]
    fn a_child_recordings_name_gives_its_pid_and_its_parents_stem() {
        let n = |s: &str| child_name(Path::new(s));
        assert_eq!(n("d/t.bin.child-12.retrace"), Some((12, "t.bin".into())));
        assert_eq!(n("d/t.child-12.child-30.retrace"), Some((30, "t.child-12".into())));
        assert_eq!(n("d/t.retrace"), None);
        assert_eq!(n("d/t.child-x.retrace"), None);
        assert_eq!(n("d/t.child-.retrace"), None);
        assert_eq!(n("d/t.child-12"), None);
    }

    #[test]
    fn the_first_terminating_kill_of_the_pid_is_the_parents_landmark() {
        let ev = vec![snap(), sys(4, 1, 0, false), sys(37, 77, 0, false), sys(37, 77, 9, true), sys(37, 99, 9, false),
            sys(37, 77, 20, false), sys(37, 77, 15, false), sys(37, 77, 9, false)];
        // The signal-0 probe, the failed kill, another pid's and SIGCHLD (ignored by default) are none of them it.
        assert_eq!(kill_landmark(&ev, 77), Some(6));
        assert_eq!(kill_landmark(&ev, 99), Some(4));
        assert_eq!(kill_landmark(&ev, 5), None);
        assert!(terminates(9) && terminates(15) && !terminates(0) && !terminates(20) && !terminates(32));
    }

    /// M2 of Task 8's review: a stop or a continue is not a kill. edge-harness pauses a process with SIGSTOP and resumes it
    /// with SIGCONT before it later SIGKILLs it, and the landmark that is named is the SIGKILL's. A signal counts when its
    /// default action ends the process on macOS (signal(3)), a core-dumping one included.
    #[test]
    fn a_stop_and_a_continue_are_not_kills_and_the_sigkill_after_them_is() {
        let ev = vec![snap(), sys(37, 77, 17, false), sys(37, 77, 19, false), sys(37, 77, 18, false), sys(37, 77, 21, false),
            sys(37, 77, 22, false), sys(37, 77, 9, false), sys(37, 77, 15, false)];
        assert_eq!(kill_landmark(&ev, 77), Some(6), "the SIGKILL, not the SIGSTOP at 1 or the SIGCONT at 2");
        assert_eq!(kill_landmark(&ev[..6], 77), None, "stop, continue, tty stop signals alone kill nothing");
        for stops in [17, 18, 19, 21, 22, 23, 29, 16, 20, 28] { assert!(!terminates(stops), "{stops} does not end a process by default"); }
        for ends in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 24, 25, 26, 27, 30, 31] { assert!(terminates(ends), "{ends} ends a process by default"); }
        let d = dir("stopcont");
        write(&d.join("t.bin"), &[snap(), sys(37, 41, 17, false), sys(37, 41, 19, false), sys(37, 41, 9, false)]);
        let child = d.join("t.bin.child-41.retrace");
        write(&child, &[snap(), sys(4, 1, 0, false)]);
        assert_eq!(killed_by_parent(&child), Some((d.join("t.bin"), 3)));
        // A parent that only stopped and resumed it did not kill it.
        write(&d.join("u.bin"), &[snap(), sys(37, 42, 17, false), sys(37, 42, 19, false)]);
        let c2 = d.join("u.bin.child-42.retrace");
        write(&c2, &[snap()]);
        assert_eq!(killed_by_parent(&c2), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_recording_its_parent_killed_names_the_parent_and_the_landmark() {
        let d = dir("killed");
        write(&d.join("t.bin"), &[snap(), sys(4, 1, 0, false), sys(37, 321, 9, false), sys(4, 1, 0, false)]);
        let child = d.join("t.bin.child-321.retrace");
        write(&child, &[snap(), sys(4, 1, 0, false)]);
        assert_eq!(killed_by_parent(&child), Some((d.join("t.bin"), 2)));
        let outcome = Outcome::Incomplete("landmark 2 (pc 0x0)".into());
        assert_eq!(replay_killed_at(&child, &outcome).as_deref(),
            Some("landmark 2, where its process was killed by the program that started it (t.bin at landmark 2)"));
        // `replay` and `debug` decide through the same function: a wall replay met first does not change the answer.
        let wall = || Outcome::Refused(retrace_arch::Unsupported::new(retrace_arch::WallCategory::Threads, "DEADLOCK"));
        assert_eq!(replay_killed_at(&child, &wall()), replay_killed_at(&child, &outcome));
        assert_eq!(replay_killed_at(&child, &Outcome::Exit { code: 0 }), None);
        assert_eq!(ended_with(&outcome, killed_by_parent(&child), 2), Some(Ended::Killed { parent: "t.bin".into(), at: 2, landmark: 2 }));
        // A parent named `X.retrace` is found by the stem too.
        write(&d.join("u.retrace"), &[snap(), sys(37, 8, 9, false)]);
        write(&d.join("u.child-8.retrace"), &[snap()]);
        assert_eq!(killed_by_parent(&d.join("u.child-8.retrace")), Some((d.join("u.retrace"), 1)));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The parent's recording is the command's own: one the run already holds is not read again, and one it does not is read once however
    /// often it is asked.
    #[test]
    fn the_parent_is_read_through_the_runs_recordings() {
        let d = dir("shared");
        write(&d.join("t.bin"), &[snap(), sys(4, 1, 0, false), sys(37, 77, 9, false)]);
        let child = d.join("t.bin.child-77.retrace");
        write(&child, &[snap(), sys(4, 1, 0, false)]);
        let own = DecodedTrace::load(&child).unwrap();
        let run = Recordings::shared();
        run.borrow_mut().decoded(&d.join("t.bin")).unwrap();
        let before = retrace_trace::decode_count();
        for _ in 0..2 { assert_eq!(killed_given(&child, &own, &run), Some((d.join("t.bin"), 2))); }
        assert_eq!(retrace_trace::decode_count(), before, "the parent the run holds was not read again");
        let fresh = Recordings::shared();
        for _ in 0..2 { assert_eq!(killed_given(&child, &own, &fresh), Some((d.join("t.bin"), 2))); }
        assert_eq!(retrace_trace::decode_count(), before + 1, "a parent the run has not seen is read once");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_recording_with_no_kill_in_its_parent_or_no_parent_or_an_ending_is_not_killed() {
        let d = dir("not");
        write(&d.join("t.bin"), &[snap(), sys(4, 1, 0, false)]);
        let alone = d.join("t.bin.child-5.retrace");
        write(&alone, &[snap(), sys(4, 1, 0, false)]);
        assert_eq!(killed_by_parent(&alone), None, "the parent never killed it");
        // Moved away from its parent (Review Focus 5): no parent beside it, so nothing to name.
        let e = dir("elsewhere");
        let moved = e.join("t.bin.child-5.retrace");
        std::fs::copy(&alone, &moved).unwrap();
        assert_eq!(killed_by_parent(&moved), None);
        assert_eq!(replay_killed_at(&moved, &Outcome::Incomplete("x".into())), None);
        assert_eq!(ended_with(&Outcome::Incomplete("x".into()), killed_by_parent(&moved), 2), Some(Ended::Stopped { landmark: 2 }));
        // A kill of a recording that did end is not what ended it.
        write(&d.join("v.bin"), &[snap(), sys(37, 6, 9, false)]);
        let done = d.join("v.bin.child-6.retrace");
        write(&done, &[snap(), Event::Exit { code: 0, thread: 0 }, snap()]);
        assert_eq!(killed_by_parent(&done), None);
        // An exit is not an incomplete ending at all.
        assert_eq!(ended_with(&Outcome::Exit { code: 0 }, None, 2), None);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&e);
    }

    #[test]
    fn a_wall_is_a_wall_and_the_text_and_json_are_the_contracts() {
        let wall = Ended::Wall { line: "chroot (syscall 61)".into() };
        assert_eq!(wall.how(), "stopped at a wall: chroot (syscall 61)");
        assert_eq!(wall.json().render(), r#"{"kind":"wall","line":"chroot (syscall 61)"}"#);
        let k = Ended::Killed { parent: "t.bin".into(), at: 12, landmark: 40 };
        assert_eq!(k.how(), "killed by the program that started it (t.bin at landmark 12)");
        assert_eq!(k.json().render(), r#"{"kind":"killed","parent":"t.bin","at":12,"landmark":40}"#);
        let s = Ended::Stopped { landmark: 7 };
        assert_eq!(s.how(), "it stops without an ending: its process was killed, or its recorder stopped");
        assert_eq!(s.json().render(), r#"{"kind":"stopped","landmark":7}"#);
        for e in [&wall, &k, &s] { assert_eq!(Ended::from_json(&e.json()).as_ref(), Some(e)); }
        assert_eq!(Ended::from_json(&crate::json::parse(r#"{"kind":"exit"}"#).unwrap()), None);
        // A kill the parent's recording shows wins over a wall replay met at the end: a killed process that sat in a
        // blocking call (a `pause`, a wait nothing wakes) ends at the deadlock wall replay raises there, and what ended
        // it was the signal. Without a kill the wall is the ending.
        let d = dir("wall");
        write(&d.join("t.bin"), &[snap(), sys(37, 9, 9, false)]);
        let child = d.join("t.bin.child-9.retrace");
        write(&child, &[snap()]);
        let wall = || Outcome::Refused(retrace_arch::Unsupported::new(retrace_arch::WallCategory::Syscalls, "chroot  (syscall 61)"));
        assert_eq!(ended_with(&wall(), killed_by_parent(&child), 1), Some(Ended::Killed { parent: "t.bin".into(), at: 1, landmark: 1 }));
        assert_eq!(ended_with(&wall(), None, 1), Some(Ended::Wall { line: "chroot (syscall 61)".into() }));
        let _ = std::fs::remove_dir_all(&d);
    }
}
