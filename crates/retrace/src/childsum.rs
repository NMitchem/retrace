//! A recording's recorded children, as `summary` and `explain` report them. A kept trace `D/Y.retrace` has its direct
//! children beside it as `D/Y.child-<pid>.retrace` (a trace named otherwise follows `childrec::children_stem`). Each
//! child is an ordinary recording, so it is summarised by running `retrace debug <child> --json` on it: the debugger
//! holds one VM per process, and the parent's session already has it.

use std::path::{Path, PathBuf};

use crate::explain::{get, get_str, get_u64, own_frame, pair_messages, panic_blocks};
use crate::json::J;

/// One panic in a child: its message and where its own code panicked.
#[derive(Clone)]
pub struct ChildPanic { pub message: String, pub file: String, pub line: u64 }

/// A recorded child's trace and how it ended.
#[derive(Clone)]
pub struct Child {
    pub pid: u64,
    pub program: String,
    pub trace: PathBuf,
    /// `exited 2` or `was killed by SIGSEGV`.
    pub ended: String,
    pub code: Option<u64>,
    pub signal: Option<String>,
    pub panics: Vec<ChildPanic>,
    pub stderr_tail: String,
    /// M63d: the parent's thread that started it; filled by the parent's `Exec::children`, `None` when unknown.
    pub thread: Option<u32>,
}

impl Child {
    /// The program's file name: what the lines call it.
    /// A child whose summary could not be read has no program: its trace's file name stands in.
    pub fn name(&self) -> &str {
        let from = if self.program.is_empty() { self.trace.as_path() } else { Path::new(&self.program) };
        from.file_name().and_then(|n| n.to_str()).unwrap_or(&self.program)
    }

    /// Whether it ended in a way a reader should look at: not exit 0, or a panic caught on the way.
    pub fn abnormal(&self) -> bool { self.ended != "exited 0" || !self.panics.is_empty() }

    pub fn to_json(&self) -> J {
        let mut v = vec![
            ("pid", J::UInt(self.pid)),
            ("thread", self.thread.map_or(J::Null, |t| J::UInt(u64::from(t)))),
            ("program", J::Str(self.program.clone())),
            ("trace", J::Str(self.trace.display().to_string())),
            ("recorded", J::Bool(true)),
            ("ended", J::Str(self.ended.clone())),
        ];
        if let Some(s) = &self.signal { v.push(("signal", J::Str(s.clone()))); }
        if let Some(c) = self.code { v.push(("code", J::UInt(c))); }
        v.push(("panics", J::Arr(self.panics.iter().map(|p| J::Obj(vec![
            ("message", J::Str(p.message.clone())), ("file", J::Str(p.file.clone())), ("line", J::UInt(p.line))])).collect())));
        v.push(("stderr_tail", J::Str(self.stderr_tail.clone())));
        J::Obj(v)
    }

    /// `file:line: message` for a panic.
    pub fn panic_text(p: &ChildPanic) -> String {
        // A message may hold blank lines (an assertion's custom message does): they add no word to the one line.
        let msg = p.message.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        if msg.is_empty() { format!("{}:{}", p.file, p.line) } else { format!("{}:{}: {msg}", p.file, p.line) }
    }
}

/// The pids and traces of `trace`'s direct children that were kept, by pid.
pub fn direct_children(trace: &Path) -> Vec<(u64, PathBuf)> {
    let stem = crate::childrec::children_stem(trace);
    let Some(name) = stem.file_name().map(|n| n.to_string_lossy().into_owned()) else { return Vec::new() };
    let dir = match stem.parent() { Some(d) if !d.as_os_str().is_empty() => d, _ => Path::new(".") };
    let prefix = format!("{name}.child-");
    let mut v: Vec<(u64, PathBuf)> = crate::runner::family_of(dir, &name).into_iter().filter_map(|p| {
        let n = p.file_name()?.to_string_lossy().into_owned();
        // A grandchild's name has another `.child-`, so its remainder is not a bare number.
        let pid: u64 = n.strip_prefix(&prefix)?.strip_suffix(".retrace")?.parse().ok()?;
        Some((pid, trace.with_file_name(&n)))
    }).collect();
    v.sort();
    v
}

/// At most this many child summaries run at once: each is a VM of its own.
const AT_ONCE: usize = 4;

/// Every direct recorded child of `trace`, each summarised in a process of its own, `AT_ONCE` at a time.
pub fn gather(trace: &Path) -> Vec<Child> {
    let kids = direct_children(trace);
    if kids.is_empty() { return Vec::new(); }
    // The control for a chase that leaves the summaries little of `explain`'s time; debug builds only.
    #[cfg(debug_assertions)]
    if let Some(n) = std::env::var("RETRACE_DEBUG_GATHER_WAIT").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(n));
    }
    // The summaries share half of what `explain` is given (`runner.rs` bounds the whole command by
    // `RETRACE_EXPLAIN_SECS`, and the parent has its own work beside this): that half is split over the rounds of
    // `AT_ONCE`, so a slow child cannot push the command past it.
    let half: u64 = std::env::var("RETRACE_EXPLAIN_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60) / 2;
    let secs = (half / kids.len().div_ceil(AT_ONCE) as u64).max(1);
    // Under `retrace test` the runner keeps a limit on this command: a summary gets no more than is left of it.
    let limit: Option<u64> = std::env::var("RETRACE_EXPLAIN_LIMIT").ok().and_then(|v| v.parse().ok());
    let exe = std::env::current_exe().unwrap_or_else(|_| "retrace".into());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done: std::sync::Mutex<Vec<Option<Child>>> = std::sync::Mutex::new(vec![None; kids.len()]);
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE.min(kids.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((pid, t)) = kids.get(i) else { break };
                let c = summarise(&exe, *pid, t, granted(secs, limit, crate::tool::since_start()), i);
                if let Ok(mut d) = done.lock() { d[i] = Some(c); }
            });
        }
    });
    let done = done.into_inner().unwrap_or_default();
    kids.iter().zip(done).map(|((pid, t), c)| c.unwrap_or_else(|| unread(*pid, t, "its summary panicked"))).collect()
}

/// The seconds a summary gets: its `share`, and under a `limit` no more than is left of it once two seconds are set
/// aside for printing what was found.
fn granted(share: u64, limit: Option<u64>, passed: std::time::Duration) -> u64 {
    let Some(limit) = limit else { return share };
    share.min(limit.saturating_sub(passed.as_secs() + 1).saturating_sub(2))
}

fn unread(pid: u64, trace: &Path, why: &str) -> Child {
    Child { pid, program: String::new(), trace: trace.to_path_buf(), ended: format!("could not be read ({why})"), code: None,
        signal: None, panics: Vec::new(), stderr_tail: String::new(), thread: None }
}

fn summarise(exe: &Path, pid: u64, trace: &Path, secs: u64, index: usize) -> Child {
    // A fresh TMPDIR of its own, removed when the summary ends, so a summary killed at its deadline leaves no
    // `retrace-dsym-*` directory (its `dsymutil` output goes there) in the caller's.
    let scratch = std::env::temp_dir().join(format!("retrace-childsum-{}-{index}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let made = std::fs::create_dir_all(&scratch).is_ok();
    let child = summarise_in(exe, pid, trace, secs, made.then_some(scratch.as_path()));
    let _ = std::fs::remove_dir_all(&scratch);
    child
}

fn summarise_in(exe: &Path, pid: u64, trace: &Path, secs: u64, tmp: Option<&Path>) -> Child {
    // The control for a summary that is still under way when `explain` is killed; debug builds only.
    #[cfg(debug_assertions)]
    let secs = if std::env::var_os("RETRACE_DEBUG_SUMMARY_UNBOUNDED").is_some() { 600 } else { secs };
    let mut cmd = std::process::Command::new(exe);
    if let Some(t) = tmp { cmd.env("TMPDIR", t); }
    // `RETRACE_CHILD_SUMMARY`: this summary does not gather the child's own children, so it starts no process of its
    // own that a timeout here could leave running.
    cmd.arg("debug").arg(trace).arg("--json").env("RETRACE_CHILD_SUMMARY", "1");
    if secs == 0 { return unread(pid, trace, "no summary within 0 s"); }
    // Under `retrace test` the whole of `explain` is one process group, which the runner kills when it ends, so a
    // summary stays in it: a signal to the group reaches it too. By itself `explain` gives it a group of its own, so that
    // what it started dies with it at its deadline.
    let ran = if std::env::var_os("RETRACE_EXPLAIN_LIMIT").is_some() { crate::tool::run(&mut cmd, None, secs) }
        else { crate::tool::run_in_group(&mut cmd, None, secs) };
    let out = match ran {
        Ok(o) => o,
        Err(crate::tool::ToolError::TimedOut) => return unread(pid, trace, &format!("no summary within {secs} s")),
        Err(crate::tool::ToolError::Spawn(e)) => return unread(pid, trace, &e),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(j) = text.lines().next().and_then(crate::json::parse) else { return unread(pid, trace, "its summary is not JSON") };
    from_summary(pid, trace, &j)
}

/// A child from the JSON of its own `summary`.
pub fn from_summary(pid: u64, trace: &Path, j: &J) -> Child {
    let ending = get(j, "ending").cloned().unwrap_or(J::Null);
    let (code, signal) = (get_u64(&ending, "code"), get_str(&ending, "signal").map(str::to_string));
    // M66 (D9): a child whose recording has no ending says how it stops, in place of `ending`.
    let no_ending = get(j, "ended").and_then(crate::ending::Ended::from_json).map(|e| {
        let how = e.how();
        how.strip_prefix("it ").map(str::to_string).unwrap_or(how)
    });
    let ended = match (get_str(&ending, "kind"), code, &signal) {
        _ if no_ending.is_some() => no_ending.unwrap_or_default(),
        (Some("exit"), Some(c), _) => format!("exited {c}"),
        (_, _, Some(s)) => format!("was killed by {s}"),
        _ => "ended in a way its summary does not say".to_string(),
    };
    let programs: Vec<&str> = match get(j, "programs") {
        Some(J::Arr(p)) => p.iter().filter_map(|x| if let J::Str(s) = x { Some(s.as_str()) } else { None }).collect(),
        _ => Vec::new(),
    };
    let panics = match get(j, "panics") { Some(J::Arr(p)) => p.clone(), _ => Vec::new() };
    let locs: Vec<Option<(String, u64)>> = panics.iter().map(|p| {
        let frames = get(p, "frames").cloned().unwrap_or(J::Null);
        let J::Arr(fs) = &frames else { return None };
        let f = fs.get(own_frame(&frames)?)?;
        Some((get_str(f, "file")?.to_string(), get_u64(f, "line")?))
    }).collect();
    let tails = format!("{}\n{}", get_str(j, "stdout_tail").unwrap_or(""), get_str(j, "stderr_tail").unwrap_or(""));
    let messages = pair_messages(&panic_blocks(&tails), &locs);
    let panics = locs.into_iter().zip(messages).filter_map(|(l, m)| {
        let (file, line) = l?;
        Some(ChildPanic { message: m.unwrap_or_default(), file, line })
    }).collect();
    Child { pid, program: programs.last().map(|s| s.to_string()).unwrap_or_default(), trace: trace.to_path_buf(), ended, code, signal,
        panics, stderr_tail: get_str(j, "stderr_tail").unwrap_or("").to_string(), thread: None }
}

/// M63d: (child pid, spawning thread) for each successful `posix_spawn` landmark before the recording's first exec:
/// the image the recording started as, whose panics `summary` finds. An exec restarts thread numbering, so spawns
/// after it name threads of another image and would not match those panics. The pid is the 4 bytes the call
/// wrote through its `*pid` argument; a call with no such write (null pointer) or that failed gives no pair.
pub fn spawn_threads(events: &[retrace_trace::Event]) -> Vec<(u64, u32)> {
    use retrace_trace::Event;
    let to = events.iter().position(|e| matches!(e, Event::Exec { .. })).unwrap_or(events.len());
    events[..to].iter().filter_map(|e| match e {
        Event::Syscall { num, err: false, writes, thread, .. } if *num == retrace_arch::SYS_POSIX_SPAWN => {
            let bytes: Vec<u8> = writes.iter().flat_map(|w| w.bytes.iter().copied()).collect();
            let pid: [u8; 4] = bytes.try_into().ok()?;
            Some((u64::from(u32::from_le_bytes(pid)), *thread))
        }
        _ => None,
    }).collect()
}

/// M63d: the children `explain` lists for panics on `threads`, and how many others it leaves to `retrace debug`. When
/// those threads started any child: theirs (the abnormal ones first), and the count of the rest the fallback would
/// have listed (the abnormal ones when `bad_only`, else all). When they started none: the fallback list, and 0.
pub fn for_panics<'c>(all: &'c [Child], threads: &[u32], bad_only: bool) -> (Vec<&'c Child>, usize) {
    let mine = |c: &&Child| c.thread.is_some_and(|t| threads.contains(&t));
    let listed = |c: &&Child| !bad_only || c.abnormal();
    if !all.iter().any(|c| mine(&c)) {
        return (all.iter().filter(listed).collect(), 0);
    }
    let (bad, ok): (Vec<&Child>, Vec<&Child>) = all.iter().filter(mine).partition(|c| c.abnormal());
    let others = all.iter().filter(|c| !mine(c)).filter(listed).count();
    (bad.into_iter().chain(ok).collect(), others)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_gets_no_more_than_is_left_of_explains_limit() {
        let s = std::time::Duration::from_millis;
        assert_eq!(granted(30, None, s(100_000)), 30, "no limit is kept on a command typed by hand");
        assert_eq!(granted(30, Some(60), s(1_000)), 30);
        assert_eq!(granted(30, Some(60), s(40_500)), 17);
        assert_eq!(granted(30, Some(60), s(59_000)), 0);
    }

    #[test]
    fn spawn_threads_reads_each_pid_before_the_first_exec() {
        use retrace_trace::{Event, Region};
        let spawn = |thread: u32, err: bool, writes: Vec<Region>| Event::Syscall { num: retrace_arch::SYS_POSIX_SPAWN,
            args: [0x1000, 0, 0, 0, 0, 0, 0, 0], ret: u64::from(err), ret1: 0, err, writes, thread, clock: 0, net: None };
        let pid = |p: u32| vec![Region { ipa: 0x4000, bytes: p.to_le_bytes().to_vec() }];
        let split = |p: u32| { let b = p.to_le_bytes(); vec![Region { ipa: 0x7ffe, bytes: b[..2].to_vec() }, Region { ipa: 0x8000, bytes: b[2..].to_vec() }] };
        let exec = Event::Exec { num: 59, args: [0; 8], path: vec![], image: vec![], script: vec![], dylinker: vec![], closed: vec![], thread: 1 };
        let ev = vec![spawn(1, false, pid(100)), spawn(5, true, vec![]), spawn(3, false, split(400)),
            spawn(4, false, vec![]), exec, spawn(2, false, pid(200))];
        assert_eq!(spawn_threads(&ev), vec![(100, 1), (400, 3)]);
    }

    #[test]
    fn for_panics_lists_the_panicking_threads_children_and_counts_the_rest() {
        let c = |pid: u64, thread: Option<u32>, ended: &str| Child { pid, program: "clitool".into(),
            trace: PathBuf::from(format!("t.child-{pid}.retrace")), ended: ended.into(), code: None, signal: None,
            panics: Vec::new(), stderr_tail: String::new(), thread };
        let cs = vec![c(10, Some(2), "exited 2"), c(11, Some(1), "exited 0"), c(12, Some(1), "exited 101"),
            c(13, None, "exited 2"), c(14, Some(2), "exited 0")];
        let pids = |(l, k): (Vec<&Child>, usize)| (l.iter().map(|x| x.pid).collect::<Vec<_>>(), k);
        assert_eq!(pids(for_panics(&cs, &[1], true)), (vec![12, 11], 2));
        assert_eq!(pids(for_panics(&cs, &[1], false)), (vec![12, 11], 3));
        assert_eq!(pids(for_panics(&cs, &[7], true)), (vec![10, 12, 13], 0));
        assert_eq!(pids(for_panics(&cs, &[7], false)), (vec![10, 11, 12, 13, 14], 0));
        assert_eq!(pids(for_panics(&cs, &[], true)), (vec![10, 12, 13], 0));
        assert_eq!(pids(for_panics(&cs, &[1, 2], true)), (vec![10, 12, 11, 14], 1));
    }

    #[test]
    fn direct_children_are_the_kept_traces_one_level_down() {
        let d = std::env::temp_dir().join(format!("retrace-childsum-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for n in ["t.7.retrace", "t.7.child-12.retrace", "t.7.child-9.retrace", "t.7.child-12.child-30.retrace", ".t.7.child-5.retrace.partial", "t.70.child-1.retrace"] {
            std::fs::write(d.join(n), b"x").unwrap();
        }
        let got = direct_children(&d.join("t.7.retrace"));
        assert_eq!(got, vec![(9, d.join("t.7.child-9.retrace")), (12, d.join("t.7.child-12.retrace"))]);
        // A trace with another name: R5.
        std::fs::write(d.join("u.bin.child-3.retrace"), b"x").unwrap();
        assert_eq!(direct_children(&d.join("u.bin")), vec![(3, d.join("u.bin.child-3.retrace"))]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_summary_of_a_recording_without_an_ending_says_how_it_stops() {
        let said = |ended: &str| from_summary(1, Path::new("t.child-1.retrace"), &crate::json::parse(&format!(
            r#"{{"programs":["/a/b"],"ended":{ended},"panics":[],"stderr_tail":"","stdout_tail":""}}"#)).unwrap()).ended;
        assert_eq!(said(r#"{"kind":"killed","parent":"t.bin","at":4,"landmark":9}"#), "killed by the program that started it (t.bin at landmark 4)");
        assert_eq!(said(r#"{"kind":"wall","line":"chroot (syscall 61)"}"#), "stopped at a wall: chroot (syscall 61)");
        assert_eq!(said(r#"{"kind":"stopped","landmark":3}"#), "stops without an ending: its process was killed, or its recorder stopped");
    }

    #[test]
    fn a_summary_gives_ending_panic_and_program() {
        let j = crate::json::parse(r#"{"programs":["/w/target/debug/clitool"],"ending":{"kind":"exit","code":101},
            "panics":[{"frames":[{"function":"std::panicking::begin","file":null,"line":null},{"function":"clitool::main","file":"/w/src/main.rs","line":12}]}],
            "stdout_tail":"","stderr_tail":"\nthread 'main' panicked at src/main.rs:12:13:\nclitool broke\nnote: run with"}"#).unwrap();
        let c = from_summary(4, Path::new("/x/t.child-4.retrace"), &j);
        assert_eq!((c.ended.as_str(), c.name(), c.code), ("exited 101", "clitool", Some(101)));
        assert_eq!(c.panics.len(), 1);
        assert_eq!(Child::panic_text(&c.panics[0]), "/w/src/main.rs:12: clitool broke");
        assert!(c.abnormal());
        // A blank line inside the message is not a second space in the line.
        let blank = ChildPanic { message: "failed: HTTP/1.1 200 OK\n\n3\nleft: \"3\"".into(), file: "/w/src/main.rs".into(), line: 12 };
        assert_eq!(Child::panic_text(&blank), "/w/src/main.rs:12: failed: HTTP/1.1 200 OK 3 left: \"3\"");
        let k = crate::json::parse(r#"{"programs":["/a/b"],"ending":{"kind":"crash","signal":"SIGSEGV"},"panics":[],"stderr_tail":"","stdout_tail":""}"#).unwrap();
        assert_eq!(from_summary(1, Path::new("t"), &k).ended, "was killed by SIGSEGV");
    }
}
