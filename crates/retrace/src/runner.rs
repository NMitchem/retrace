//! M62 T4: `retrace test <program> [args...]`, the ambient runner (spec 6a and 12). It is what an agent's session
//! sets as cargo's runner, so every test binary runs under it. Its promise is never worse than native: a passing
//! test leaves nothing, a failing one keeps its recording and prints `explain`'s lines, and anything retrace cannot
//! record runs natively after one line saying why.
//!
//! Every limit here is on the user's time, so it is measured on the monotonic clock (`tool::Since`), never by counting
//! the short sleeps between two `try_wait` polls: macOS stretches those, at background priority about 20 times. A
//! recording's age is measured against the newest one, since clippy denies `SystemTime::now` (determinism).
use std::ffi::OsStr;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, SystemTime};

use crate::cargo_layout::{build_layout_target, hashed_name, target_dir};
use crate::tool::{poll_for, Since};

/// How long a recorder is given to end after a signal forwarded to it.
const SIGNAL_GRACE: Duration = Duration::from_secs(3);
/// `explain` says what it is doing when it has run this long.
const EXPLAIN_TELL: Duration = Duration::from_secs(5);
const MIN_FREE_GIB: f64 = 2.0;
/// At most this many kept recordings per directory (a recording with its children counts once).
const KEEP: usize = 8;
/// Of those, the oldest go while the families (a trace plus its children) total more than this; never one under the
/// young threshold, and never the one just kept.
const KEEP_BYTES: u64 = 4 << 30;
const YOUNG_SECS: u64 = 600;
const DEFAULT_BUDGET: u64 = 300;
const DEFAULT_EXPLAIN: u64 = 60;

/// How a recording ended, from the recorder's status file (`record --status`).
#[derive(Debug, PartialEq)]
pub struct Status {
    pub kind: String, pub code: Option<i64>, pub signal: Option<i64>, pub line: String,
    /// M63b: the status carries a non-empty `children_incomplete` list (a child was not fully recorded).
    pub children_incomplete: bool,
    /// The first entry of `children_incomplete`: its program and why (empty when the list is).
    pub gap: Option<(String, String)>,
    /// M67: the list is non-empty and every entry says only that something was still running.
    pub only_still_running: bool,
    /// M63c: children `--children` would have recorded, started natively under `--count-children` (0 when absent).
    pub children_skipped: u64,
    /// M63c: libtest's failing test names, in the listed order (empty when absent).
    pub failed_tests: Vec<String>,
    /// M67: how many tests libtest said it ran (0 when absent).
    pub tests_ran: u64,
}

/// M63c: what `RETRACE_CHILDREN` asks of `retrace test`: unset or any other value than `0` and `1` records the
/// failing tests again with their children, `1` records children in the first run, `0` never.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ChildMode { Rerun, Always, Never }

pub fn child_mode(v: Option<&str>) -> ChildMode {
    match v { Some("1") => ChildMode::Always, Some("0") => ChildMode::Never, _ => ChildMode::Rerun }
}

/// The most failing tests the rerun names.
pub const RERUN_MAX: usize = 3;

/// libtest options that take a value, joined (`--x=v`, `-Zv`) or followed by it.
const VALUE_OPTS: [&str; 7] = ["--logfile", "--test-threads", "--skip", "--color", "--format", "-Z", "--shuffle-seed"];

/// The rerun's arguments (spec §11): the user's options with their values, without libtest's free arguments (the
/// filters), the user's own `--exact` and anything from `--` on; then `--exact` and the first `RERUN_MAX` of `failed`.
/// Returns them and how many failures were left out. Without `failed`, the arguments unchanged.
pub fn rerun_args(args: &[String], failed: &[String]) -> (Vec<String>, usize) {
    if failed.is_empty() { return (args.to_vec(), 0); }
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--" { break; }
        if a == "--exact" { continue; }
        if VALUE_OPTS.contains(&a.as_str()) {
            out.push(a.clone());
            if let Some(v) = it.next() { out.push(v.clone()); }
        } else if a.starts_with('-') {
            out.push(a.clone());
        }
    }
    out.push("--exact".to_string());
    out.extend(failed.iter().take(RERUN_MAX).cloned());
    (out, failed.len().saturating_sub(RERUN_MAX))
}

/// M63d: what follows `retrace: failed again` (spec Goal 1): `: ` and the second run's failing names (at most three,
/// then `, and <k> more`), then, when the second run was given names (`ran`), ` (<names> passed this time)` for those
/// that no longer fail. Empty when nothing failed.
pub fn again_names(ran: Option<&[String]>, failed: &[String]) -> String {
    if failed.is_empty() { return String::new(); }
    let mut out = format!(": {}", failed.iter().take(RERUN_MAX).cloned().collect::<Vec<_>>().join(", "));
    if failed.len() > RERUN_MAX { out.push_str(&format!(", and {} more", failed.len() - RERUN_MAX)); }
    if let Some(ran) = ran {
        let passed = ran.iter().filter(|r| !failed.contains(r)).cloned().collect::<Vec<_>>();
        if !passed.is_empty() { out.push_str(&format!(" ({} passed this time)", passed.join(", "))); }
    }
    out
}

/// Parse the status file's one flat JSON object. `None` for anything that is not one with a `kind`.
pub fn parse_status(json: &str) -> Option<Status> {
    let b: Vec<char> = json.trim().chars().collect();
    let mut i = 0;
    let ws = |i: &mut usize| while *i < b.len() && b[*i].is_whitespace() { *i += 1 };
    fn string(b: &[char], i: &mut usize) -> Option<String> {
        if b.get(*i) != Some(&'"') { return None; }
        *i += 1;
        let mut s = String::new();
        loop {
            let c = *b.get(*i)?;
            *i += 1;
            match c {
                '"' => return Some(s),
                '\\' => {
                    let e = *b.get(*i)?;
                    *i += 1;
                    match e {
                        'n' => s.push('\n'), 'r' => s.push('\r'), 't' => s.push('\t'), 'b' => s.push('\u{8}'), 'f' => s.push('\u{c}'),
                        'u' => {
                            let h: String = b.get(*i..*i + 4)?.iter().collect();
                            *i += 4;
                            s.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?)?);
                        }
                        c => s.push(c),
                    }
                }
                c => s.push(c),
            }
        }
    }
    ws(&mut i);
    if b.get(i) != Some(&'{') { return None; }
    i += 1;
    let (mut kind, mut code, mut signal, mut line, mut gaps, mut gap) = (None, None, None, String::new(), false, None);
    let (mut skipped, mut failed_tests) = (0u64, Vec::new());
    let mut ran = 0u64;
    let mut only_still_running = false;
    loop {
        ws(&mut i);
        match b.get(i)? {
            '}' => break,
            ',' => { i += 1; continue; }
            _ => {}
        }
        let key = string(&b, &mut i)?;
        ws(&mut i);
        if b.get(i) != Some(&':') { return None; }
        i += 1;
        ws(&mut i);
        if b.get(i) == Some(&'"') {
            let v = string(&b, &mut i)?;
            match key.as_str() { "kind" => kind = Some(v), "line" => line = v, _ => {} }
        } else if b.get(i) == Some(&'[') {
            // A list (`children_incomplete`): skip to its matching `]`, strings and all; it is non-empty when
            // anything but whitespace sits between the brackets.
            let (mut depth, mut empty, mut strs) = (0usize, true, Vec::new());
            loop {
                let c = *b.get(i)?;
                match c {
                    '"' => { strs.push(string(&b, &mut i)?); empty = false; continue; }
                    '[' => depth += 1,
                    ']' => { depth -= 1; if depth == 0 { i += 1; break; } }
                    c if !c.is_whitespace() => empty = false,
                    _ => {}
                }
                i += 1;
            }
            if key == "failed_tests" { failed_tests = strs.clone(); }
            if key == "children_incomplete" {
                gaps = !empty;
                // The first entry's `program` and `line` values: the string after each key's first mention.
                let after = |k: &str| strs.iter().position(|x| x == k).and_then(|j| strs.get(j + 1)).cloned().unwrap_or_default();
                if gaps { gap = Some((after("program"), after("line"))); }
                let mut reasons = strs.windows(2).filter(|w| w[0] == "line").map(|w| w[1].as_str()).peekable();
                only_still_running = reasons.peek().is_some() && reasons.all(crate::childrec::only_still_running);
            }
        } else {
            let st = i;
            while i < b.len() && !matches!(b[i], ',' | '}') { i += 1; }
            let t: String = b[st..i].iter().collect();
            let n = t.trim().parse::<i64>().ok();
            match key.as_str() { "code" => code = n, "signal" => signal = n, "children_skipped" => skipped = n.unwrap_or(0).max(0) as u64,
                "tests_ran" => ran = n.unwrap_or(0).max(0) as u64, _ => {} }
        }
    }
    Some(Status { kind: kind?, code, signal, line, children_incomplete: gaps, gap, only_still_running, children_skipped: skipped, failed_tests, tests_ran: ran })
}

/// Is `p` a cargo test binary: `.../deps/<name>-<16 lowercase hex digits>`, or, in the layout cargo 1.100 uses,
/// `.../build/<pkg>/<H>/out/<name>-<H>` with `H` the file's own suffix?
pub fn is_cargo_test_binary(p: &Path) -> bool {
    if build_layout_target(p).is_some() { return true; }
    if p.parent().and_then(Path::file_name) != Some(OsStr::new("deps")) { return false; }
    p.file_name().and_then(OsStr::to_str).and_then(hashed_name).is_some()
}

/// Where recordings go (spec 6a): `$RETRACE_DIR`; else `<target>/retrace` when the program sits in
/// `<target>/<profile>/deps` or in cargo 1.100's `<target>/<profile>/build/<pkg>/<H>/out`; else `$TMPDIR/retrace`.
pub fn trace_dir(program: &Path, retrace_dir: Option<&OsStr>, tmpdir: &Path) -> PathBuf {
    if let Some(d) = retrace_dir.filter(|d| !d.is_empty()) { return PathBuf::from(d); }
    if let Some(t) = target_dir(program).filter(|t| !t.as_os_str().is_empty()) { return t.join("retrace"); }
    tmpdir.join("retrace")
}

/// The recordings to delete: of `kept` (path, age in seconds, the family's bytes: the trace plus its children), all
/// but the newest `cap`, then the oldest of the rest while their bytes exceed `cap_bytes`. Never one younger than
/// `young_secs` (another session may be reading it), and a young one over the byte cap is skipped, not a stop.
pub fn retention_victims(kept: &[(PathBuf, u64, u64)], cap: usize, cap_bytes: u64, young_secs: u64) -> Vec<PathBuf> {
    let mut v: Vec<&(PathBuf, u64, u64)> = kept.iter().collect();
    v.sort_by_key(|e| e.1);
    let mut victims: Vec<PathBuf> = Vec::new();
    let mut left: Vec<&(PathBuf, u64, u64)> = Vec::new();
    for (i, e) in v.into_iter().enumerate() {
        if i >= cap && e.1 >= young_secs { victims.push(e.0.clone()); } else { left.push(e); }
    }
    let mut total: u64 = left.iter().map(|e| e.2).sum();
    for e in left.into_iter().rev() {
        if total <= cap_bytes { break; }
        if e.1 >= young_secs { victims.push(e.0.clone()); total -= e.2; }
    }
    victims
}

fn strip_quotes(s: &str) -> String { s.chars().filter(|c| !matches!(c, '"' | '\'')).collect() }

/// Is this `[section]` header one that can hold this Mac's runner?
fn target_section(header: &str) -> bool {
    let h = header.trim().trim_start_matches('[').trim_end_matches(']').trim();
    let q = strip_quotes(h);
    if q == "target.aarch64-apple-darwin" { return true; }
    if let Some(cfg) = q.strip_prefix("target.cfg(") {
        // A name inside `not(` is the other-OS case negated, which does apply here.
        let mut rest = cfg;
        let mut kept = String::new();
        while let Some(i) = rest.find("not(") {
            kept.push_str(&rest[..i]);
            // skip the balanced group
            let mut depth = 0;
            let mut end = rest.len();
            for (k, c) in rest[i + 3..].char_indices() {
                match c { '(' => depth += 1, ')' => { depth -= 1; if depth == 0 { end = i + 3 + k + 1; break; } } _ => {} }
            }
            rest = &rest[end..];
        }
        kept.push_str(rest);
        return !["windows", "linux", "x86", "android", "wasm"].iter().any(|w| kept.contains(w));
    }
    false
}

/// The first `runner = ...` of a target section of one config file's text, split into words.
fn runner_in(text: &str) -> Option<Vec<String>> {
    let mut inside = false;
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let l = raw.split('#').next().unwrap_or("").trim();
        if l.starts_with('[') { inside = target_section(l); continue; }
        if !inside { continue; }
        let Some(rest) = l.strip_prefix("runner").map(str::trim_start).and_then(|r| r.strip_prefix('=')) else { continue };
        let mut val = rest.trim().to_string();
        if val.starts_with('[') {
            while !val.contains(']') {
                match lines.next() { Some(n) => { val.push(' '); val.push_str(n.split('#').next().unwrap_or("").trim()); } None => break }
            }
            let inner = val.trim_start_matches('[').split(']').next().unwrap_or("");
            let words: Vec<String> = inner.split(',').map(|w| strip_quotes(w.trim())).filter(|w| !w.is_empty()).collect();
            if !words.is_empty() { return Some(words); }
        } else {
            let words: Vec<String> = strip_quotes(&val).split_whitespace().map(String::from).collect();
            if !words.is_empty() { return Some(words); }
        }
    }
    None
}

/// The runner and the directory its relative path is taken from.
fn find_runner(manifest_dir: Option<&Path>, cargo_home: &Path) -> Option<(Vec<String>, PathBuf)> {
    let try_dir = |dot_cargo: &Path| -> Option<(Vec<String>, PathBuf)> {
        for name in ["config.toml", "config"] {
            if let Some(r) = std::fs::read_to_string(dot_cargo.join(name)).ok().and_then(|t| runner_in(&t)) {
                // `retrace test` as its own runner would exec itself forever.
                if r.first().is_some_and(|p| Path::new(p).file_name() == Some(OsStr::new("retrace"))) && r.get(1).map(String::as_str) == Some("test") {
                    return None;
                }
                return Some((r, dot_cargo.parent().unwrap_or(Path::new(".")).to_path_buf()));
            }
        }
        None
    };
    for d in manifest_dir.into_iter().flat_map(Path::ancestors) {
        if let Some(r) = try_dir(&d.join(".cargo")) { return Some(r); }
    }
    try_dir(cargo_home)
}

/// The project's own cargo runner for this target, if its configuration names one (spec 12.3): the first `runner`
/// in `.cargo/config.toml` or `.cargo/config` in the manifest directory and its ancestors, then in `cargo_home`.
#[cfg_attr(not(test), allow(dead_code))] // the spec's interface; `run` uses `find_runner`, which also returns the base directory
pub fn project_runner(manifest_dir: Option<&Path>, cargo_home: &Path) -> Option<Vec<String>> {
    find_runner(manifest_dir, cargo_home).map(|r| r.0)
}

fn say(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Replace this process with the program, natively. Returns only on failure, as an exit code.
fn exec_native(program: &str, args: &[String]) -> i32 {
    let err = Command::new(program).args(args).exec();
    say(&format!("retrace: could not run {program}: {err}"));
    127
}

fn env_secs(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn code_of(st: ExitStatus) -> i32 { st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0)) }

/// Wait for `child` for `secs` seconds; on the bound, SIGKILL it. `None` is the bound.
fn wait_bounded(child: &mut Child, secs: u64) -> Option<ExitStatus> {
    if let Some(Ok(st)) = poll_for(Duration::from_secs(secs), || child.try_wait().transpose()) { return Some(st); }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// The files of `stem`'s children, recursively (a nested child's name has another `.child-<pid>`): the hidden
/// partials and statuses of a run in flight (`.<stem>.child-<pid>….retrace.partial`, `….status`, `….status.tmp`) and
/// the kept traces (`<stem>.child-<pid>….retrace`). `stem` is a trace's name without `.retrace`. Sorted.
pub fn family_of(dir: &Path, stem: &str) -> Vec<PathBuf> {
    let (hidden, kept) = (format!(".{stem}.child-"), format!("{stem}.child-"));
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        (n.starts_with(&hidden) && (n.ends_with(".retrace.partial") || n.ends_with(".status") || n.ends_with(".status.tmp")))
            || (n.starts_with(&kept) && n.ends_with(".retrace"))
    }).map(|e| e.path()).collect();
    v.sort();
    v
}

/// Only the in-flight part of a family: a run's own leftovers, never a kept trace an earlier run of the same stem
/// (a reused pid) left.
fn hidden_family(dir: &Path, stem: &str) -> Vec<PathBuf> {
    family_of(dir, stem).into_iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).collect()
}

/// The process group of the recorder, and the signal the runner was interrupted by: set by `forward`, which does
/// nothing else (async-signal-safe).
static GROUP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static GOT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
const FORWARDED: [i32; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

extern "C" fn forward(sig: i32) {
    use std::sync::atomic::Ordering::SeqCst;
    GOT.store(sig, SeqCst);
    let g = GROUP.load(SeqCst);
    // SAFETY: kill(2) is async-signal-safe.
    if g > 0 { unsafe { libc::kill(-g, sig); } }
}

/// While the recorder runs, SIGINT, SIGTERM, SIGHUP and SIGQUIT go to its whole process group (it is in its own, so a
/// terminal's ^C does not reach it). Returns the dispositions to restore.
fn install_forwarding() -> Vec<(i32, libc::sighandler_t)> {
    GROUP.store(0, std::sync::atomic::Ordering::SeqCst);
    GOT.store(0, std::sync::atomic::Ordering::SeqCst);
    FORWARDED.iter().map(|&sig| {
        // SAFETY: signal(2) with a handler that only touches atomics and calls kill(2); restored by the caller.
        let prev = unsafe { libc::signal(sig, forward as extern "C" fn(i32) as libc::sighandler_t) };
        // A signal the caller ignores (a background job's SIGHUP, nohup) stays ignored.
        if prev == libc::SIG_IGN { unsafe { libc::signal(sig, libc::SIG_IGN); } }
        (sig, prev)
    }).collect()
}

fn kill_group(g: i32, sig: i32) {
    // SAFETY: kill(2) of the recorder's own process group.
    if g > 0 { unsafe { libc::kill(-g, sig); } }
}

/// `wait_bounded` for a recorder in its own process group `g`: on the bound, or a few seconds after a forwarded
/// signal that did not end it, SIGKILL the whole group. `None` is the bound or the signal.
fn wait_group(child: &mut Child, secs: u64, g: i32) -> Option<ExitStatus> {
    use std::sync::atomic::Ordering::SeqCst;
    GROUP.store(g, SeqCst);
    // A signal that arrived before the group id was published.
    let early = GOT.load(SeqCst);
    if early != 0 { kill_group(g, early); }
    let mut signalled: Option<Since> = None;
    let ended = poll_for(Duration::from_secs(secs), || match child.try_wait() {
        Ok(Some(st)) => Some(Some(st)),
        Err(_) => Some(None),
        Ok(None) if GOT.load(SeqCst) != 0 && signalled.get_or_insert_with(Since::now).passed() > SIGNAL_GRACE => Some(None),
        Ok(None) => None,
    });
    if let Some(Some(st)) = ended { return if GOT.load(SeqCst) != 0 { None } else { Some(st) }; }
    kill_group(g, libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn free_gib(dir: &Path) -> Option<f64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 { return None; }
    Some(s.f_bavail as f64 * s.f_frsize as f64 / (1u64 << 30) as f64)
}

/// A recorded failure's retention (`KEEP`, `KEEP_BYTES`). Ages are taken against the just-kept recording's mtime,
/// since the wall clock is off limits.
fn apply_retention(dir: &Path, newest: &Path, young: u64) {
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    let reference = mtime(newest);
    let mut kept = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let n = p.file_name().and_then(OsStr::to_str).unwrap_or("");
        // `<name>.<pid>.retrace` only: a directory shared with other files loses none of them.
        let Some(stem) = n.strip_suffix(".retrace") else { continue };
        if !stem.rsplit_once('.').is_some_and(|(_, pid)| !pid.is_empty() && pid.bytes().all(|c| c.is_ascii_digit())) { continue; }
        let len = |f: &Path| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let bytes = len(&p) + family_of(dir, stem).iter().filter(|f| !f.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).map(|f| len(f)).sum::<u64>();
        kept.push((p.clone(), reference.duration_since(mtime(&p)).map(|d| d.as_secs()).unwrap_or(0), bytes));
    }
    for v in retention_victims(&kept, KEEP, KEEP_BYTES, young) {
        if let Some(stem) = v.file_name().and_then(OsStr::to_str).and_then(|n| n.strip_suffix(".retrace")) {
            for f in family_of(dir, stem) { let _ = std::fs::remove_file(f); }
        }
        let _ = std::fs::remove_file(v);
    }
    sweep_hidden(dir, young);
}

/// Move `partial` to `wanted`, or to `<stem>.<n>.retrace` for the first free n: a kept recording is never
/// overwritten, so a reused pid cannot replace one an earlier line named. `hard_link` fails if the name exists.
fn keep_unique(partial: &Path, wanted: &Path) -> std::io::Result<PathBuf> {
    let mut target = wanted.to_path_buf();
    for n in 2..1000u32 {
        match std::fs::hard_link(partial, &target) {
            Ok(()) => { let _ = std::fs::remove_file(partial); return Ok(target); }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stem = wanted.file_name().and_then(OsStr::to_str).and_then(|n| n.strip_suffix(".retrace")).unwrap_or("kept");
                target = wanted.with_file_name(format!("{stem}.{n}.retrace"));
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many recordings of this name"))
}

/// How old a run's leftovers must be before another run may delete them: older than any run's own budget.
pub fn young_secs(budget: u64) -> u64 { YOUNG_SECS.max(budget.saturating_add(60)) }

/// What an interrupted run left behind: hidden partials and status files, swept by the young-file rule, ages taken
/// against the newest file in `dir` (the wall clock is off limits).
fn sweep_hidden(dir: &Path, young: u64) {
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    let Some(reference) = entries.iter().map(|p| mtime(p)).max() else { return };
    let mut hidden = Vec::new();
    for p in &entries {
        let n = p.file_name().and_then(OsStr::to_str).unwrap_or("");
        if is_hidden_leftover(n) { hidden.push((p.clone(), reference.duration_since(mtime(p)).map(|d| d.as_secs()).unwrap_or(0))); }
    }
    for v in sweep_victims(&hidden, young) { let _ = std::fs::remove_file(v); }
}

/// A hidden file `retrace test` makes while it runs: `.<name>.<pid>.retrace.partial`, `.<name>.<pid>.status[.tmp]`.
fn is_hidden_leftover(n: &str) -> bool {
    n.starts_with('.') && (n.ends_with(".retrace.partial") || n.ends_with(".status") || n.ends_with(".status.tmp"))
}

/// Of hidden leftovers (path, age in seconds), those at least `young_secs` old; a younger one may be a live run's.
/// They never count toward the cap of kept recordings.
pub fn sweep_victims(hidden: &[(PathBuf, u64)], young_secs: u64) -> Vec<PathBuf> {
    hidden.iter().filter(|e| e.1 >= young_secs).map(|e| e.0.clone()).collect()
}

/// `<reason>` of a fallback line from retrace's own last line: no `retrace: ` prefix, no ` - see <url>` suffix.
fn reason_of(line: &str) -> String {
    let l = line.strip_prefix("retrace: ").unwrap_or(line);
    l.rsplit_once(" - see ").map(|(a, _)| a).unwrap_or(l).to_string()
}

/// What one recording run left: how the recorder ended and its status file's text.
struct Recorded { waited: Option<ExitStatus>, text: Option<String> }

/// How a recording run is read (the first run's steps 5-7, and the rerun's).
enum Class { Pass, Failure, Unusable(String), Gap(String, String) }

fn classify(waited: &Option<ExitStatus>, status: &Option<Status>, budget: u64) -> Class {
    let reason = match (waited, status) {
        (None, _) => Some(format!("the recording ran past {budget} s")),
        (Some(st), None) => Some(match st.code() { Some(c) => format!("retrace failed: exit {c}"), None => format!("retrace failed: signal {}", st.signal().unwrap_or(0)) }),
        (Some(_), Some(s)) => match (s.kind.as_str(), s.code) {
            ("exit", Some(0)) => None,
            ("exit" | "crash" | "signal", _) => Some(String::new()),
            _ => Some(if s.line.is_empty() { format!("the recording ended as {}", s.kind) } else { reason_of(&s.line) }),
        },
    };
    // A child that was not fully recorded leaves nothing usable (R2: the recorder has read the children's statuses).
    if reason.as_ref().is_none_or(String::is_empty) {
        if let Some((prog, line)) = status.as_ref().and_then(|s| s.gap.as_ref()) {
            let prog = Path::new(prog).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| prog.clone());
            return Class::Gap(prog, reason_of(line));
        }
    }
    match reason { None => Class::Pass, Some(r) if r.is_empty() => Class::Failure, Some(r) => Class::Unusable(r) }
}

/// One recorder run in its own process group with the runner's signal forwarding, bounded by `budget`: spawn, wait,
/// kill what the group still holds, read and remove the status file. `quiet` points stdin, stdout and stderr at
/// `/dev/null` (the rerun). `Err` when the recorder cannot be spawned.
fn record_run(exe: &Path, flags: &[&str], (status_path, partial): (&Path, &Path), program: &str, args: &[String],
              budget: u64, quiet: bool) -> std::io::Result<Recorded>
{
    #[cfg(debug_assertions)]
    if quiet && std::env::var_os("RETRACE_DEBUG_RERUN_SPAWN_FAIL").is_some() {
        return Err(std::io::Error::other("injected spawn failure"));
    }
    let mut cmd = Command::new(exe);
    cmd.arg("record").arg("--status").arg(status_path).arg("-o").arg(partial).args(flags);
    cmd.arg(program).args(args).env("RETRACE_STALL_ENDS", "1").env("RETRACE_FORK_ENDS", "1").process_group(0);
    // What tells the recorder that this process will kill its group when it ends.
    cmd.env("RETRACE_RUNNER", std::process::id().to_string());
    if quiet { cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()); }
    let restore = install_forwarding();
    let restore_all = |restore: Vec<(i32, libc::sighandler_t)>| for (sig, prev) in restore {
        // SAFETY: restores the disposition read by `install_forwarding`.
        unsafe { libc::signal(sig, prev); }
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => { restore_all(restore); return Err(e); }
    };
    let group = child.id() as i32;
    let waited = wait_group(&mut child, budget, group);
    // Whatever the group still holds (a child the test did not wait for) goes with it.
    kill_group(group, libc::SIGKILL);
    GROUP.store(0, std::sync::atomic::Ordering::SeqCst);
    restore_all(restore);
    let text = std::fs::read_to_string(status_path).ok();
    let _ = std::fs::remove_file(status_path);
    let _ = std::fs::remove_file(format!("{}.tmp", status_path.display()));
    Ok(Recorded { waited, text })
}

/// `retrace test <program> [args...]`, or `retrace test --check`. The whole argv is `a`.
pub fn run(a: &[String]) -> i32 {
    if a.get(2).map(String::as_str) == Some("--check") { return crate::vm_preflight().err().unwrap_or(0); }
    let Some(program) = a.get(2) else {
        say("retrace: usage: retrace test <program> [<args>...]");
        return 2;
    };
    let args = &a[3..];
    let ppath = Path::new(program);
    let name = ppath.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| program.clone());

    // 1. The project's own runner is never replaced.
    let is_test = is_cargo_test_binary(ppath);
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    if let Some((runner, base)) = home.as_deref().map(|h| find_runner(manifest.as_deref(), h))
        .unwrap_or_else(|| find_runner(manifest.as_deref(), Path::new("/nonexistent")))
    {
        if is_test {
            say(&format!("retrace: not recorded (this project has its own cargo runner, {})", runner.join(" ")));
        }
        let mut prog = PathBuf::from(&runner[0]);
        if prog.is_relative() && runner[0].contains('/') { prog = base.join(prog); }
        let err = Command::new(&prog).args(&runner[1..]).arg(program).args(args).exec();
        say(&format!("retrace: could not run {}: {err}", prog.display()));
        return 127;
    }
    // 2. Not a test, or a benchmark (a calibration loop never converges on the synthetic clock).
    if args.iter().any(|a| a == "--bench") {
        return exec_native(program, args);
    }
    if std::env::var_os("RETRACE_TEST_ALL").is_none_or(|v| v.is_empty()) && !is_test {
        return exec_native(program, args);
    }
    // 3. Somewhere to record, with room.
    let tmp = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    let dir = trace_dir(ppath, std::env::var_os("RETRACE_DIR").as_deref(), &tmp);
    let pid = std::process::id();
    let status_path = dir.join(format!(".{name}.{pid}.status"));
    let trace = dir.join(format!("{name}.{pid}.retrace"));
    // Recorded under a hidden name and renamed only when kept, so an interrupted run never leaves a recording
    // that counts among the newest eight.
    let partial = dir.join(format!(".{name}.{pid}.retrace.partial"));
    let natively = |why: String| -> i32 {
        say(&format!("retrace: not recorded ({why}): running {name} natively"));
        exec_native(program, args)
    };
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&status_path, b"")) {
        return natively(format!("cannot write to {}: {e}", dir.display()));
    }
    let budget = env_secs("RETRACE_TEST_BUDGET", DEFAULT_BUDGET);
    // The empty status file just written is the newest file, so it is the age reference for the sweep.
    sweep_hidden(&dir, young_secs(budget));
    let _ = std::fs::remove_file(&status_path);
    if let Some(g) = free_gib(&dir).filter(|g| *g < MIN_FREE_GIB) {
        return natively(format!("only {g:.1} GiB free on {}", dir.display()));
    }
    // 4. Record.
    let exe = match std::env::current_exe() { Ok(e) => e, Err(e) => return natively(format!("retrace failed: {e}")) };
    // The family's stem: the partial's name without its dot and suffix, which its children's names extend.
    let stem = format!("{name}.{pid}");
    let mode = child_mode(std::env::var("RETRACE_CHILDREN").ok().as_deref());
    let flag = match mode { ChildMode::Always => "--children", ChildMode::Rerun => "--count-children", ChildMode::Never => "" };
    let flags: Vec<&str> = if flag.is_empty() { vec![] } else { vec![flag] };
    // The rerun's own hidden names.
    let rstem = format!("{name}.{pid}.rerun");
    let rstatus = dir.join(format!(".{rstem}.status"));
    let rpartial = dir.join(format!(".{rstem}.retrace.partial"));
    let first = match record_run(&exe, &flags, (&status_path, &partial), program, args, budget, false) {
        Ok(r) => r,
        Err(e) => return natively(format!("retrace failed: {e}")),
    };
    let (waited, text) = (first.waited, first.text);
    let drop_trace = || {
        for (p, s) in [(&partial, &stem), (&rpartial, &rstem)] {
            let _ = std::fs::remove_file(p);
            for f in hidden_family(&dir, s) { let _ = std::fs::remove_file(f); }
        }
        let _ = std::fs::remove_file(&rstatus);
    };
    let interrupted = std::sync::atomic::AtomicI32::load(&GOT, std::sync::atomic::Ordering::SeqCst);
    if interrupted != 0 {
        // The user's interrupt ends the run as it would have ended the test: nothing kept, nothing run again.
        drop_trace();
        // SAFETY: the default disposition, then the signal itself, so the exit status says which.
        unsafe { libc::signal(interrupted, libc::SIG_DFL); libc::raise(interrupted); }
        return 128 + interrupted;
    }

    let status = match (&waited, text.as_deref().and_then(parse_status)) {
        (None, _) => None,
        (Some(_), s) => s,
    };
    let class = classify(&waited, &status, budget);
    if let Class::Gap(prog, line) = &class {
        drop_trace();
        say(&format!("retrace: not recorded (a child process, {prog}, stopped at: {line}): the output above is from the partial recorded run; running {name} natively"));
        return exec_native(program, args);
    }
    let reason: Option<String> = match &class { Class::Pass => None, Class::Unusable(r) => Some(r.clone()), Class::Failure | Class::Gap(..) => Some(String::new()) };
    // M63c: a failure whose run started programs `--children` would have recorded is run again with them recorded.
    let (mut kept_partial, mut kept_stem) = (partial.clone(), stem.clone());
    // The status of the second run, where its recording is the one kept.
    let mut kept_status: Option<Status> = None;
    if let (Class::Failure, ChildMode::Rerun, Some(s)) = (&class, mode, &status) {
        if s.children_skipped > 0 {
            let (rargs, left) = rerun_args(args, &s.failed_tests);
            if let Some(g) = free_gib(&dir).filter(|g| *g < MIN_FREE_GIB) {
                say(&format!("retrace: the run with child processes was not recorded (only {g:.1} GiB free on {}); the recording kept is the first run's, without child processes", dir.display()));
            } else {
            if s.failed_tests.is_empty() {
                say(&format!("retrace: running {name} again with its child processes recorded"));
            } else {
                let names = s.failed_tests.iter().take(RERUN_MAX).cloned().collect::<Vec<_>>().join(", ");
                let more = if left > 0 { format!(" ({left} more failed, not run again)") } else { String::new() };
                say(&format!("retrace: running the failing tests again with their child processes recorded: {names}{more}"));
            }
            let again = record_run(&exe, &["--children"], (&rstatus, &rpartial), program, &rargs, budget, true);
            let sig = std::sync::atomic::AtomicI32::load(&GOT, std::sync::atomic::Ordering::SeqCst);
            if sig != 0 {
                drop_trace();
                // SAFETY: as above.
                unsafe { libc::signal(sig, libc::SIG_DFL); libc::raise(sig); }
                return 128 + sig;
            }
            let not_recorded = |why: &str| say(&format!("retrace: the run with child processes was not recorded ({why}); the recording kept is the first run's, without child processes"));
            match again {
                Err(e) => { not_recorded(&format!("retrace failed: {e}")); }
                Ok(r) if r.waited.as_ref().is_some_and(|w| w.code() == Some(70)) => {
                    not_recorded(&format!("an internal error in retrace, a bug: please report it at {}", crate::ISSUES_URL));
                }
                Ok(r) => {
                    let st2 = match (&r.waited, r.text.as_deref().and_then(parse_status)) { (None, _) => None, (Some(_), s) => s };
                    let ran: Option<Vec<String>> = (!s.failed_tests.is_empty()).then(|| s.failed_tests.iter().take(RERUN_MAX).cloned().collect());
                    let n = again_names(ran.as_deref(), st2.as_ref().map_or(&[][..], |x| x.failed_tests.as_slice()));
                    match classify(&r.waited, &st2, budget) {
                        Class::Failure => {
                            let mut children = hidden_family(&dir, &rstem);
                            children.retain(|p| p.file_name().and_then(OsStr::to_str).is_some_and(|named| named.contains(".child-") && named.ends_with(".retrace.partial")));
                            if children.iter().any(|p| crate::childrec::keepable(p)) {
                                say(&format!("retrace: failed again{n}; the recording kept has its child processes"));
                                let _ = std::fs::remove_file(&partial);
                                for f in hidden_family(&dir, &stem) { let _ = std::fs::remove_file(f); }
                                kept_partial = rpartial.clone();
                                kept_stem = rstem.clone();
                                kept_status = st2;
                            } else if !children.is_empty() {
                                say(&format!("retrace: failed again{n}, but no recording of its child processes could be kept; the recording kept is the first run's"));
                            } else {
                                say(&format!("retrace: failed again{n}, but started none of the program's own binaries; the recording kept is the first run's"));
                            }
                        }
                        Class::Pass => say("retrace: passed when run again (a test that fails only after other tests, or a flaky one); the recording kept is the first run's, without child processes"),
                        Class::Unusable(why) => not_recorded(&why),
                        Class::Gap(prog, line) => not_recorded(&format!("a child process, {prog}, stopped at: {line}")),
                    }
                }
            }
            // Whatever the rerun left that is not the kept recording.
            if kept_partial != rpartial {
                let _ = std::fs::remove_file(&rpartial);
                for f in hidden_family(&dir, &rstem) { let _ = std::fs::remove_file(f); }
            }
            }
        }
    }
    match reason {
        // 5. A passing run leaves nothing.
        None => { drop_trace(); 0 }
        // 7. Nothing usable was recorded.
        Some(r) if !r.is_empty() => {
            drop_trace();
            let ran = !(status.is_none() && waited.as_ref().is_some_and(|st| matches!(st.code(), Some(2 | 4))));
            let note = if ran { "the output above is from the partial recorded run; " } else { "" };
            say(&format!("retrace: not recorded ({r}): {note}running {name} natively"));
            exec_native(program, args)
        }
        // 6. A failure: keep it, explain it, confirm it natively.
        Some(_) => {
            let kept = keep_unique(&kept_partial, &trace);
            let trace = match kept { Ok(t) => t, Err(e) => {
                drop_trace();
                say(&format!("retrace: not recorded (cannot keep the recording: {e}): running {name} natively"));
                return exec_native(program, args);
            } };
            // R4: each child's partial becomes `Y.child-<pid>.retrace` beside `Y.retrace`, before retention and explain.
            let ykept = trace.file_name().and_then(OsStr::to_str).and_then(|n| n.strip_suffix(".retrace")).unwrap_or("").to_string();
            for f in hidden_family(&dir, &kept_stem) {
                let n = f.file_name().and_then(OsStr::to_str).unwrap_or("").to_string();
                // A recorder the kill above stopped before it had written anything leaves nothing to open.
                if let Some(rest) = n.strip_prefix(&format!(".{kept_stem}")).and_then(|r| r.strip_suffix(".partial")).filter(|r| r.ends_with(".retrace"))
                    .filter(|_| crate::childrec::keepable(&f)) {
                    let _ = std::fs::hard_link(&f, dir.join(format!("{ykept}{rest}")));
                }
                let _ = std::fs::remove_file(&f);
            }
            apply_retention(&dir, &trace, young_secs(budget));
            // Where the limit ends the explanation of a run of several tests, one of the failing ones by itself is
            // the quicker question. The run spoken of is the one whose recording is kept and explained.
            let alone = kept_status.as_ref().or(status.as_ref()).filter(|s| s.tests_ran != 1).and_then(|s| s.failed_tests.first());
            let sig = explain(&exe, &trace, alone.map(String::as_str));
            if sig != 0 {
                // SAFETY: as above.
                unsafe { libc::signal(sig, libc::SIG_DFL); libc::raise(sig); }
                return 128 + sig;
            }
            // The recorded run's own status: what the program did, and what we exit with if a native run cannot tell.
            let recorded = status.as_ref().map(|s| match (s.kind.as_str(), s.code, s.signal) {
                ("exit", Some(c), _) => c as i32,
                (_, _, Some(sig)) => 128 + sig as i32,
                _ => 1,
            }).unwrap_or(1);
            match Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                Err(e) => { say(&format!("retrace: could not run {name} natively: {e}")); recorded }
                Ok(mut c) => match wait_bounded(&mut c, budget) {
                    Some(st) if st.success() => {
                        say("retrace: a native run passed; this failure happened only under recording (a flaky test, or retrace's own infidelity): the recording is kept");
                        0
                    }
                    Some(st) => { say(&format!("retrace: a native run fails too (exit {})", code_of(st))); code_of(st) }
                    None => { say(&format!("retrace: a native run did not finish within {budget} s: the recording is kept")); recorded }
                },
            }
        }
    }
}

/// `retrace debug <trace> --script explain`, its `retrace:` lines on our stderr, bounded. It runs in a process group
/// of its own, with a `TMPDIR` of its own: however it ends, what it started is killed and what it made there removed.
/// The signals the runner gets meanwhile go to that group; the one that came is returned (0 for none). `alone` is a
/// failing test to name where the limit ends it.
fn explain(exe: &Path, trace: &Path, alone: Option<&str>) -> i32 {
    use std::sync::atomic::Ordering::SeqCst;
    let secs = env_secs("RETRACE_EXPLAIN_SECS", DEFAULT_EXPLAIN);
    let mut cmd = Command::new(exe);
    cmd.arg("debug").arg(trace).args(["--script", "explain"]);
    // What tells it that its caller keeps this limit, and that this process kills its group when it ends. Should this
    // process be killed first, it ends itself a little later.
    cmd.env("RETRACE_EXPLAIN_LIMIT", secs.to_string());
    let scratch = std::env::temp_dir().join(format!("retrace-explain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    if std::fs::create_dir_all(&scratch).is_ok() { cmd.env("TMPDIR", &scratch); }
    let restore = install_forwarding();
    let mut group = 0;
    let looking = || say(&format!("retrace: looking for the line that wrote the value (at most {secs} s); RETRACE_EXPLAIN_SECS changes that"));
    let ran = crate::tool::run_keeping(&mut cmd, secs, EXPLAIN_TELL, looking, |g| {
        group = g;
        GROUP.store(g, SeqCst);
        // A signal that arrived before the group id was published.
        let early = GOT.load(SeqCst);
        if early != 0 { kill_group(g, early); }
    });
    kill_group(group, libc::SIGKILL);
    GROUP.store(0, SeqCst);
    for (sig, prev) in restore {
        // SAFETY: restores the disposition read by `install_forwarding`.
        unsafe { libc::signal(sig, prev); }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let got = GOT.load(SeqCst);
    if got != 0 { return got; }
    match ran {
        // Its own alarm ends it only where this process was not there to: stopped with its job, say.
        Ok(crate::tool::Ran::Ended(o)) if o.status.signal() == Some(libc::SIGALRM) => {
            for l in complete_retrace_lines(&o.stdout) { say(&l); }
            say(&limit_line(secs, alone, trace));
        }
        Ok(crate::tool::Ran::Ended(o)) => {
            let text = String::from_utf8_lossy(&o.stdout);
            let mut any = false;
            for l in text.lines().filter(|l| l.starts_with("retrace:")) { say(l); any = true; }
            if !any { say(&format!("retrace: no explanation: ask retrace debug {}", trace.display())); }
        }
        Ok(crate::tool::Ran::TimedOut { stdout }) => {
            for l in complete_retrace_lines(&stdout) { say(&l); }
            say(&limit_line(secs, alone, trace));
        }
        Err(e) => {
            let e = match e { crate::tool::ToolError::Spawn(e) => e, crate::tool::ToolError::TimedOut => "timed out".to_string() };
            say(&format!("retrace: could not run explain ({e}): ask retrace debug {}", trace.display()));
        }
    }
    0
}

/// What is said when the limit ends an explanation. Where a recording is too long to be explained in any limit, a run
/// of one failing test by itself still is. No command is given: `cargo test <name>` runs nothing, and says `ok`, for an
/// ignored test and for one in a member of a workspace with a root package.
fn limit_line(secs: u64, alone: Option<&str>, trace: &Path) -> String {
    let ask = format!("ask retrace debug {}", trace.display());
    match alone {
        Some(t) => format!("retrace: no explanation within {secs} s: this run is long, so run one failing test by itself ({t}), or {ask}"),
        None => format!("retrace: no explanation within {secs} s: {ask}"),
    }
}

/// The `retrace:` lines of an `explain` that was killed: only those it finished, a last one without its newline being
/// cut off wherever it happened to be.
fn complete_retrace_lines(stdout: &[u8]) -> Vec<String> {
    let whole = stdout.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    String::from_utf8_lossy(&stdout[..whole]).lines().filter(|l| l.starts_with("retrace:")).map(str::to_string).collect()
}

/// M67: how many tests libtest said it ran: the sum of its `running N tests` lines.
pub fn libtest_ran(stdout: &[u8]) -> u64 {
    String::from_utf8_lossy(stdout).lines()
        .filter_map(|l| l.strip_prefix("running ").and_then(|r| r.strip_suffix(" tests").or_else(|| r.strip_suffix(" test"))))
        .filter_map(|n| n.parse::<u64>().ok()).sum()
}

/// M63c: the test names of the last `failures:` list in libtest's output (read lossily) that a `test result: ` line
/// follows: after the last line that is exactly `failures:`, the lines of four spaces and a name, blank lines before
/// the first name skipped.
pub fn libtest_failures(stdout: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(stdout);
    let lines: Vec<&str> = text.lines().collect();
    // Only a list libtest's summary follows counts: a later line starting `test result: `.
    let Some(last) = lines.iter().rposition(|l| l.starts_with("test result: ")) else { return Vec::new() };
    let Some(at) = lines[..last].iter().rposition(|l| *l == "failures:") else { return Vec::new() };
    let mut names = Vec::new();
    for l in &lines[at + 1..last] {
        match l.strip_prefix("    ") {
            Some(n) if !n.is_empty() => names.push(n.to_string()),
            _ if l.is_empty() && names.is_empty() => {}
            _ => break,
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf { PathBuf::from(s) }

    #[test]
    fn the_line_at_the_limit_names_a_test_only_where_there_is_one_to_name() {
        let t = Path::new("/r/t.retrace");
        assert_eq!(limit_line(60, Some("a::b"), t), "retrace: no explanation within 60 s: this run is long, so run one failing test by itself \
            (a::b), or ask retrace debug /r/t.retrace");
        assert_eq!(limit_line(60, None, t), "retrace: no explanation within 60 s: ask retrace debug /r/t.retrace");
        assert_eq!(libtest_ran(b"\nrunning 1 test\ntest a ... ok\n"), 1);
        assert_eq!(libtest_ran(b"running 139 tests\nrunning away\nrunning 2 tests\n"), 141);
    }

    #[test]
    fn a_line_cut_off_by_the_deadline_is_dropped() {
        let out = b"> explain\nretrace: ended: exited with 101\nretrace:   in a::b at x.rs:3\nretrace:   last wri";
        assert_eq!(complete_retrace_lines(out), vec!["retrace: ended: exited with 101", "retrace:   in a::b at x.rs:3"]);
        assert!(complete_retrace_lines(b"retrace: half a li").is_empty());
        assert!(complete_retrace_lines(b"").is_empty());
    }

    #[test]
    fn libtest_failures_reads_the_last_list() {
        let pretty = b"running 3 tests\ntest a ... ok\ntest b::c ... FAILED\ntest d - should panic ... FAILED\n\nfailures:\n\n---- b::c stdout ----\nfailures:\n    not_a_test\n\nthread 'b::c' panicked\n\nfailures:\n    b::c\n    d\n\ntest result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(libtest_failures(pretty), vec!["b::c".to_string(), "d".to_string()]);
        let terse = b"running 2 tests\n.F\nfailures:\n\n---- x stdout ----\nboom\n\nfailures:\n    x\n\ntest result: FAILED. 1 passed; 1 failed;\n";
        assert_eq!(libtest_failures(terse), vec!["x".to_string()]);
        assert!(libtest_failures(b"running 1 test\ntest a ... ok\n\ntest result: ok.\n").is_empty());
        assert!(libtest_failures(b"\xff\xfe not utf-8 failures:\n").is_empty());
        assert_eq!(libtest_failures(b"failures:\n    \xffbad\n\ntest result: FAILED.\n"), vec!["\u{fffd}bad".to_string()]);
        // A list no `test result:` follows is not libtest's.
        assert!(libtest_failures(b"failures:\n    x\n").is_empty());
        assert!(libtest_failures(b"test result: FAILED.\nfailures:\n    x\n").is_empty());
        let timed = b"failures:\n    a\n    b\n\nfailures (time limit exceeded):\n    b\n\ntest result: FAILED. 0 passed; 2 failed;\n";
        assert_eq!(libtest_failures(timed), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn cargo_test_binaries_are_recognised() {
        assert!(is_cargo_test_binary(&p("target/debug/deps/ledger-844be10fb1d57b0c")));
        assert!(!is_cargo_test_binary(&p("target/debug/ledger")));
        assert!(!is_cargo_test_binary(&p("target/debug/deps/ledger")));
        assert!(!is_cargo_test_binary(&p("target/debug/deps/ledger-844be10fb1d57b0")));
        assert!(!is_cargo_test_binary(&p("target/debug/deps/ledger-844BE10FB1D57B0C")));
        assert!(!is_cargo_test_binary(&p("/tmp/rustdoctestX/rust_out")));
        // cargo 1.100's layout: the hash directory must be the file's own suffix.
        assert!(is_cargo_test_binary(&p("/w/target/debug/build/ledger/844be10fb1d57b0c/out/ledger-844be10fb1d57b0c")));
        assert!(!is_cargo_test_binary(&p("/w/target/debug/build/ledger/0000000000000000/out/ledger-844be10fb1d57b0c")));
        assert!(!is_cargo_test_binary(&p("/w/target/debug/build/ledger/844be10fb1d57b0c/out/ledger")));
        assert!(!is_cargo_test_binary(&p("/w/target/debug/build/ledger/844be10fb1d57b0c/ledger-844be10fb1d57b0c")));
        assert!(!is_cargo_test_binary(&p("/w/target/debug/xx/ledger/844be10fb1d57b0c/out/ledger-844be10fb1d57b0c")));
    }

    #[test]
    fn trace_dir_follows_the_spec() {
        let t = Path::new("/tmpdir");
        let prog = p("/w/target/debug/deps/ledger-844be10fb1d57b0c");
        assert_eq!(trace_dir(&prog, Some(OsStr::new("/x")), t), p("/x"));
        assert_eq!(trace_dir(&prog, Some(OsStr::new("")), t), p("/w/target/retrace"));
        assert_eq!(trace_dir(&prog, None, t), p("/w/target/retrace"));
        assert_eq!(trace_dir(&p("/w/hello"), None, t), p("/tmpdir/retrace"));
        let new = p("/w/target/debug/build/ledger/844be10fb1d57b0c/out/ledger-844be10fb1d57b0c");
        assert_eq!(trace_dir(&new, None, t), p("/w/target/retrace"));
        assert_eq!(trace_dir(&new, Some(OsStr::new("/x")), t), p("/x"));
    }

    #[test]
    fn retention_spares_young_and_newest() {
        // Ten recordings, ages in seconds: the two oldest beyond the newest eight go, unless young.
        let mk = |ages: &[u64]| ages.iter().map(|a| (p(&format!("r{a}")), *a, 0)).collect::<Vec<_>>();
        let old = mk(&[10, 20, 30, 40, 50, 60, 70, 80, 5000, 9000]);
        let mut v = retention_victims(&old, 8, KEEP_BYTES, 600);
        v.sort();
        assert_eq!(v, vec![p("r5000"), p("r9000")]);
        // The same ten, all young: nothing is deleted.
        let young = mk(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert!(retention_victims(&young, 8, KEEP_BYTES, 600).is_empty());
        // The ninth and tenth are beyond the cap, but one is young.
        let mixed = mk(&[1, 2, 3, 4, 5, 6, 7, 8, 100, 9000]);
        assert_eq!(retention_victims(&mixed, 8, KEEP_BYTES, 600), vec![p("r9000")]);
        assert!(retention_victims(&mk(&[5000, 6000]), 8, KEEP_BYTES, 600).is_empty());
    }

    #[test]
    fn retention_caps_the_total_size() {
        const G: u64 = 1 << 30;
        let mk = |v: &[(u64, u64)]| v.iter().map(|(a, b)| (p(&format!("r{a}")), *a, *b * G)).collect::<Vec<_>>();
        let sorted = |mut v: Vec<PathBuf>| { v.sort(); v };
        // 7 GiB: the oldest go until 3 GiB remain.
        assert_eq!(sorted(retention_victims(&mk(&[(10, 3), (5000, 2), (9000, 2)]), 8, 4 * G, 600)), vec![p("r5000"), p("r9000")]);
        // Only as many as needed.
        assert_eq!(retention_victims(&mk(&[(10, 2), (5000, 1), (9000, 2)]), 8, 4 * G, 600), vec![p("r9000")]);
        // Young families stay over the cap; an old one behind them still goes.
        assert_eq!(retention_victims(&mk(&[(10, 3), (20, 3), (9000, 1)]), 8, 4 * G, 600), vec![p("r9000")]);
        // The just-kept one (age 0) alone over the cap stays.
        assert!(retention_victims(&mk(&[(0, 5)]), 8, 4 * G, 600).is_empty());
        // Count first, then size: ten 1 GiB families; count takes the two oldest, size four more.
        let ten = mk(&(1..=10u64).map(|i| (i * 1000, 1)).collect::<Vec<_>>());
        assert_eq!(sorted(retention_victims(&ten, 8, 4 * G, 600)), sorted((5..=10u64).map(|i| p(&format!("r{}", i * 1000))).collect()));
    }

    #[test]
    fn apply_retention_deletes_whole_families_by_size_and_nothing_else() {
        const G: u64 = 1 << 30;
        let d = std::env::temp_dir().join(format!("retrace-retention-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (name, gib, age) in [
            ("a-0123456789abcdef.11.retrace", 3, 9000u64),
            ("a-0123456789abcdef.11.child-5.retrace", 1, 9000),
            ("a-0123456789abcdef.22.retrace", 2, 5000),
            ("a-0123456789abcdef.33.retrace", 1, 0),
            ("notes.bin", 5, 9000),
        ] {
            let f = std::fs::File::create(d.join(name)).unwrap();
            f.set_len(gib * G).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age)).unwrap();
        }
        apply_retention(&d, &d.join("a-0123456789abcdef.33.retrace"), 600);
        let mut names_left: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names_left.sort();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(names_left, vec!["a-0123456789abcdef.22.retrace", "a-0123456789abcdef.33.retrace", "notes.bin"]);
    }

    #[test]
    fn project_runner_reads_the_config() {
        let d = std::env::temp_dir().join(format!("retrace-runner-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let sub = d.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(project_runner(Some(&sub), &home), None);
        std::fs::create_dir_all(d.join(".cargo")).unwrap();
        std::fs::write(d.join(".cargo/config.toml"), "[build]\nrunner = \"no\"\n[target.aarch64-apple-darwin]\nrunner = \"tools/codesign-run.sh\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), Some(vec!["tools/codesign-run.sh".into()]));
        std::fs::write(d.join(".cargo/config.toml"), "[target.'cfg(target_os = \"macos\")']\nrunner = [\"wrap\", \"--x\"]\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), Some(vec!["wrap".into(), "--x".into()]));
        std::fs::write(d.join(".cargo/config.toml"), "[target.'cfg(not(windows))']\nrunner = \"w\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), Some(vec!["w".into()]));
        std::fs::write(d.join(".cargo/config.toml"), "[target.'cfg(windows)']\nrunner = \"w\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), None);
        std::fs::write(d.join(".cargo/config.toml"), "[target.x86_64-unknown-linux-gnu]\nrunner = \"qemu\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), None);
        std::fs::write(d.join(".cargo/config.toml"), "[target.aarch64-apple-darwin]\nrunner = \"retrace test\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), None, "retrace test as its own runner is not a project runner");
        std::fs::write(home.join("config.toml"), "[target.aarch64-apple-darwin]\nrunner = \"homewrap\"\n").unwrap();
        assert_eq!(project_runner(Some(&sub), &home), Some(vec!["homewrap".into()]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_sweep_spares_young_hidden_files_and_they_never_count() {
        assert!(is_hidden_leftover(".a-0123456789abcdef.12.retrace.partial"));
        assert!(is_hidden_leftover(".a.12.status") && is_hidden_leftover(".a.12.status.tmp"));
        assert!(!is_hidden_leftover("a.12.retrace") && !is_hidden_leftover(".keep.me"));
        let h = vec![(p(".a.1.retrace.partial"), 5000), (p(".a.2.status"), 9000), (p(".a.3.retrace.partial"), 30), (p(".a.4.status.tmp"), 599)];
        assert_eq!(sweep_victims(&h, 600), vec![p(".a.1.retrace.partial"), p(".a.2.status")]);
        // Ten hidden leftovers beside eight kept recordings change nothing about the kept ones' victims.
        let kept: Vec<_> = (0..8u64).map(|a| (p(&format!("r{a}")), a, 0)).collect();
        assert!(retention_victims(&kept, 8, KEEP_BYTES, 600).is_empty());
    }

    #[test]
    fn every_run_sweeps_old_hidden_leftovers_and_the_threshold_follows_the_budget() {
        assert_eq!(young_secs(300), 600);
        assert_eq!(young_secs(600), 660);
        assert_eq!(young_secs(0), 600);
        let d = std::env::temp_dir().join(format!("retrace-sweep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let old = d.join(".t.1.retrace.partial");
        let young = d.join(".t.2.retrace.partial");
        let kept = d.join("t.3.retrace");
        for f in [&old, &young, &kept] { std::fs::write(f, b"x").unwrap(); }
        // The wall clock is off limits: ages are relative to a fixed epoch offset, the kept file the newest.
        let at = |f: &Path, secs: u64| std::fs::File::options().write(true).open(f).unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        at(&old, 1_000_000 - 5000);
        at(&young, 1_000_000 - 100);
        at(&kept, 1_000_000);
        sweep_hidden(&d, young_secs(300));
        assert!(!old.exists() && young.exists() && kept.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_kept_recording_never_overwrites_an_earlier_one() {
        let d = std::env::temp_dir().join(format!("retrace-keep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let want = d.join("t.7.retrace");
        for (i, body) in ["one", "two", "three"].iter().enumerate() {
            let part = d.join(format!(".t.7.retrace.partial{i}"));
            std::fs::write(&part, body).unwrap();
            let got = keep_unique(&part, &want).unwrap();
            assert_eq!(std::fs::read_to_string(&got).unwrap(), *body);
            assert!(!part.exists());
            if i == 0 { assert_eq!(got, want); } else { assert_eq!(got, d.join(format!("t.7.{}.retrace", i + 1))); }
        }
        assert_eq!(std::fs::read_to_string(&want).unwrap(), "one");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn status_parses() {
        assert_eq!(parse_status("{\"kind\":\"exit\",\"code\":101,\"line\":\"\"}\n"),
            Some(Status { kind: "exit".into(), code: Some(101), signal: None, line: String::new(), children_incomplete: false, gap: None, only_still_running: false, children_skipped: 0, failed_tests: vec![], tests_ran: 0 }));
        let s = parse_status("{\"kind\":\"wall\",\"line\":\"retrace: unsupported: \\\"x\\\" - see u\"}").unwrap();
        assert_eq!((s.kind.as_str(), s.line.as_str()), ("wall", "retrace: unsupported: \"x\" - see u"));
        assert_eq!(parse_status("{\"kind\":\"crash\",\"signal\":11,\"line\":\"l\"}").unwrap().signal, Some(11));
        let g = parse_status("{\"kind\":\"exit\",\"code\":0,\"line\":\"\",\"children_incomplete\":[{\"pid\":1,\"program\":\"/x]\",\"line\":\"l\"}]}").unwrap();
        assert!(g.children_incomplete && g.kind == "exit" && g.code == Some(0));
        assert_eq!(g.gap, Some(("/x]".to_string(), "l".to_string())));
        assert!(!parse_status("{\"kind\":\"exit\",\"children_incomplete\":[ ],\"code\":2}").unwrap().children_incomplete);
        assert_eq!(parse_status("{\"kind\":\"exit\",\"children_incomplete\":[ ],\"code\":2}").unwrap().code, Some(2));
        assert_eq!(parse_status(""), None);
        assert_eq!(parse_status("{\"code\":1}"), None);
    }

    #[test]
    fn a_family_is_the_stems_children_recursively() {
        let d = std::env::temp_dir().join(format!("retrace-family-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mine = [".t.7.child-1.retrace.partial", ".t.7.child-1.child-2.retrace.partial", ".t.7.child-3.status",
            ".t.7.child-3.status.tmp", "t.7.child-4.retrace", "t.7.child-4.child-5.retrace"];
        // Not this family: the parent itself, another stem sharing a prefix, a kept parent, other suffixes.
        let others = [".t.7.retrace.partial", ".t.7.status", "t.7.retrace", ".t.70.child-1.retrace.partial", "t.70.child-1.retrace",
            "t.7.2.child-1.retrace", "x.t.7.child-1.retrace", "t.7.child-1.txt", ".t.7.child-1.other"];
        for n in mine.iter().chain(others.iter()) { std::fs::write(d.join(n), b"x").unwrap(); }
        let got: Vec<String> = family_of(&d, "t.7").iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let mut want: Vec<String> = mine.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(got, want);
        let hidden: Vec<String> = hidden_family(&d, "t.7").iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(hidden.len(), 4, "{hidden:?}");
        assert_eq!(family_of(&d, "t.7.2").len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reasons_lose_their_frame() {
        assert_eq!(reason_of("retrace: unsupported: posix_spawn (x) - see https://h/walls.md#process-creation"), "unsupported: posix_spawn (x)");
        assert_eq!(reason_of("plain"), "plain");
    }

    #[test]
    fn child_mode_is_three_way() {
        assert_eq!(child_mode(Some("1")), ChildMode::Always);
        assert_eq!(child_mode(Some("0")), ChildMode::Never);
        for v in [None, Some(""), Some("yes"), Some("2")] { assert_eq!(child_mode(v), ChildMode::Rerun); }
    }

    #[test]
    fn rerun_args_keep_the_users_and_name_three() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(rerun_args(&a(&["foo", "--skip", "bar", "--include-ignored", "--test-threads=1"]), &a(&["x::b", "x::a"])),
            (a(&["--skip", "bar", "--include-ignored", "--test-threads=1", "--exact", "x::b", "x::a"]), 0));
        assert_eq!(rerun_args(&a(&["--exact", "ok", "nochild_fails", "--test-threads", "1"]), &a(&["nochild_fails"])),
            (a(&["--test-threads", "1", "--exact", "nochild_fails"]), 0));
        assert_eq!(rerun_args(&a(&["-Z", "unstable-options", "--format=json", "-Zx", "a", "--", "b"]), &a(&["t"])),
            (a(&["-Z", "unstable-options", "--format=json", "-Zx", "--exact", "t"]), 0));
        assert_eq!(rerun_args(&a(&["--test-threads=1"]), &a(&["a", "b", "c", "d", "e"])),
            (a(&["--test-threads=1", "--exact", "a", "b", "c"]), 2));
        assert_eq!(rerun_args(&a(&["--format", "json", "f"]), &[]), (a(&["--format", "json", "f"]), 0));
    }

    #[test]
    fn again_names_say_which_failed_and_which_passed() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert_eq!(again_names(Some(s(&["panic", "wrongout"]).as_slice()), &s(&["panic", "wrongout"])), ": panic, wrongout");
        assert_eq!(again_names(Some(s(&["panic", "wrongout"]).as_slice()), &s(&["panic"])), ": panic (wrongout passed this time)");
        assert_eq!(again_names(Some(s(&["a", "b", "c"]).as_slice()), &s(&["b"])), ": b (a, c passed this time)");
        // The second run's order, whatever the first's.
        assert_eq!(again_names(Some(s(&["a", "b"]).as_slice()), &s(&["b", "a"])), ": b, a");
        assert_eq!(again_names(None, &s(&["a", "b", "c", "d", "e"])), ": a, b, c, and 2 more");
        assert_eq!(again_names(None, &s(&["a"])), ": a");
        assert_eq!(again_names(Some(s(&["a"]).as_slice()), &[]), "");
        assert_eq!(again_names(None, &[]), "");
    }

    #[test]
    fn parse_status_reads_the_m63c_fields() {
        let s = parse_status(r#"{"kind":"exit","code":101,"line":"","children_skipped":2,"failed_tests":["a::b","c \"q\""]}"#).unwrap();
        assert_eq!((s.children_skipped, s.failed_tests.clone()), (2, vec!["a::b".to_string(), "c \"q\"".to_string()]));
        let t = parse_status(r#"{"kind":"exit","code":0,"line":""}"#).unwrap();
        assert_eq!((t.children_skipped, t.failed_tests.len()), (0, 0));
    }

    #[test]
    fn the_reruns_leftovers_are_swept() {
        for n in [".t-0123456789abcdef.77.rerun.retrace.partial", ".t-0123456789abcdef.77.rerun.status",
                  ".t-0123456789abcdef.77.rerun.status.tmp", ".t-0123456789abcdef.77.rerun.child-9.retrace.partial"] {
            assert!(is_hidden_leftover(n), "{n}");
        }
    }
}
