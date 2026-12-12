//! M66 (D9): how a recording without an ending ends. A recording has none when its recorder stopped at a wall, was
//! killed, or when the program that started the recorded process killed it (a child under `record --children`, which
//! the program ended with `kill`). `debug` and `gdbserver` open every such recording whose records are intact and say
//! which of the three it is; `replay` names a kill in its incomplete-recording line.

use std::path::{Path, PathBuf};

use retrace_core::{DecodedTrace, Outcome};
use retrace_trace::Event;

use crate::json::J;

/// The pid in a child recording's name and the name it follows: `t.bin.child-12.retrace` is child 12 of `t.bin`, and
/// `t.child-12.child-30.retrace` child 30 of `t.child-12`. `None` for a name with no `.child-<pid>` at its end.
fn child_name(trace: &Path) -> Option<(i32, String)> {
    let base = trace.file_name()?.to_str()?.strip_suffix(".retrace")?;
    let (stem, pid) = base.rsplit_once(".child-")?;
    if stem.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) { return None; }
    Some((pid.parse().ok()?, stem.to_string()))
}

/// Whether the program's `kill` of `sig` ends a process that has installed nothing: SIGKILL, or a signal whose default
/// action terminates.
fn terminates(sig: u64) -> bool {
    (1..=31).contains(&sig) && retrace_arch::default_action(sig) == retrace_arch::DefaultAction::Terminate
}

/// The first of `parent`'s landmarks that is a successful `kill` of `pid` by a signal that terminates.
fn kill_landmark(parent: &[Event], pid: i32) -> Option<usize> {
    parent.iter().position(|e| matches!(e,
        Event::Syscall { num, args, err: false, .. }
            if *num == retrace_arch::SYS_KILL && args[0] as u32 as i32 == pid && terminates(args[1])))
}

/// `killed_by_parent` for a recording already decoded.
pub fn killed_given(trace: &Path, own: &DecodedTrace) -> Option<(PathBuf, usize)> {
    if own.is_complete() { return None; }
    let (pid, stem) = child_name(trace)?;
    // A parent named `X.retrace` has its children `X.child-<pid>.retrace`; one named otherwise (`t.bin`) is its own stem.
    let parent = [format!("{stem}.retrace"), stem].into_iter().map(|n| trace.with_file_name(n)).find(|p| p.is_file())?;
    let at = kill_landmark(DecodedTrace::load(&parent).ok()?.events(), pid)?;
    Some((parent, at))
}

/// Whether the program that started `trace`'s process killed it: the parent recording (the name without its last
/// `.child-<pid>`) and the landmark of the parent's first `kill` of that pid with SIGKILL, or with a signal whose
/// default terminates, when `trace` has no ending. `None` when either is missing.
pub fn killed_by_parent(trace: &Path) -> Option<(PathBuf, usize)> {
    killed_given(trace, &DecodedTrace::load(trace).ok()?)
}

/// A recording's file name, as the lines name it.
fn file_name(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

/// What `retrace replay` says in place of `landmark <n> (pc <hex>)` when the program killed the recorded process:
/// the incomplete line's "at" text.
pub fn killed_at(trace: &Path) -> Option<String> {
    let (parent, at) = killed_by_parent(trace)?;
    // Where replay stopped: past the last record, the landmark count `Outcome::Incomplete`'s own text names.
    let landmark = DecodedTrace::load(trace).ok()?.events().len();
    Some(format!("landmark {landmark}, where its process was killed by the program that started it ({} at landmark {at})",
        file_name(&parent)))
}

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
/// a crash or a fatal signal). A wall replay met itself is `Wall`; otherwise a kill the parent's recording shows is
/// `Killed`, and anything else `Stopped`.
pub fn ended_with(outcome: &Outcome, killed: Option<(PathBuf, usize)>, landmark: usize) -> Option<Ended> {
    match outcome {
        Outcome::Exit { .. } | Outcome::Crash { .. } | Outcome::Signal { .. } => None,
        Outcome::Refused(u) => Some(Ended::Wall { line: retrace_arch::one_line(&u.what) }),
        Outcome::Incomplete(_) => Some(match killed {
            Some((parent, at)) => Ended::Killed { parent: file_name(&parent), at, landmark },
            None => Ended::Stopped { landmark },
        }),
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

    #[test]
    fn a_recording_its_parent_killed_names_the_parent_and_the_landmark() {
        let d = dir("killed");
        write(&d.join("t.bin"), &[snap(), sys(4, 1, 0, false), sys(37, 321, 9, false), sys(4, 1, 0, false)]);
        let child = d.join("t.bin.child-321.retrace");
        write(&child, &[snap(), sys(4, 1, 0, false)]);
        assert_eq!(killed_by_parent(&child), Some((d.join("t.bin"), 2)));
        assert_eq!(killed_at(&child).as_deref(),
            Some("landmark 2, where its process was killed by the program that started it (t.bin at landmark 2)"));
        let outcome = Outcome::Incomplete("landmark 2 (pc 0x0)".into());
        assert_eq!(ended_with(&outcome, killed_by_parent(&child), 2), Some(Ended::Killed { parent: "t.bin".into(), at: 2, landmark: 2 }));
        // A parent named `X.retrace` is found by the stem too.
        write(&d.join("u.retrace"), &[snap(), sys(37, 8, 9, false)]);
        write(&d.join("u.child-8.retrace"), &[snap()]);
        assert_eq!(killed_by_parent(&d.join("u.child-8.retrace")), Some((d.join("u.retrace"), 1)));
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
        assert_eq!(killed_at(&moved), None);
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
        // A wall wins over a kill: replay met it itself.
        let d = dir("wall");
        write(&d.join("t.bin"), &[snap(), sys(37, 9, 9, false)]);
        let child = d.join("t.bin.child-9.retrace");
        write(&child, &[snap()]);
        let u = retrace_arch::Unsupported::new(retrace_arch::WallCategory::Syscalls, "chroot  (syscall 61)");
        assert_eq!(ended_with(&Outcome::Refused(u), killed_by_parent(&child), 1), Some(Ended::Wall { line: "chroot (syscall 61)".into() }));
        let _ = std::fs::remove_dir_all(&d);
    }
}
