//! `retrace debug <trace> --script '…'` — a scripted, deterministic reverse-debugger over a
//! recorded trace. Commands are `;`-separated; each echoes itself (`> <command>`) then its output.
//! Every printed byte derives from guest state, the script, or fixed strings — no host pointers, no
//! timing, no map-iteration order — so a transcript is bit-reproducible (the Task 6 e2e contract).

use std::io::Write;
use crate::json::{hex, J};
use crate::recordings::{Recordings, Shared};
use std::path::Path;
use std::rc::Rc;
use retrace_core::{checkpointed_seek, Advance, Armed, CheckpointCache, Outcome, ReplayReport, ReplaySession, Stepped, ThreadState};
use retrace_core::symbols::Symbols;
use retrace_core::{exec_epochs, Epoch};

/// The `x <addr> <len>` length ceiling: a larger span is a *parse* error (deterministic Err → exit
/// 5), guarding the inherited u64 span-overflow edge at the CLI boundary before any VM work.
const MAX_EXAMINE_LEN: usize = 65536;

/// Checkpoint cache sizing (M4): a byte budget generous enough to hold several tens of mid-run
/// checkpoints without unbounded growth on a long debug session, and a single-step cost gate that
/// only bothers caching positions genuinely expensive to reach (landmark replay is native-speed and
/// excluded from this count).
const CHECKPOINT_BYTE_BUDGET: usize = 256 * 1024 * 1024;
const CHECKPOINT_COST_GATE_STEPS: u64 = 64;
/// M67: the budget of a recording opened `beside` another. A command that follows a value into other programs' recordings holds
/// the cursors of several at once; the first keeps today's budget and each of the others a quarter of it.
const BESIDE_CHECKPOINT_BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// One parsed debugger command. `Break`/`Delete` carry a guest VA; `Examine` carries (VA, len);
/// `Stepi`/`ReverseStepi` carry a repeat count (default 1); `RegsOf` carries a thread id (M15).
/// `Watch` carries (VA, len, an optional thread scope — M15 Task 8): the hardware slot is global
/// (one vCPU, no per-thread DBGW), so a thread scope is a debugger-side filter applied at the hit
/// sites, never armed in hardware.
#[derive(Debug, PartialEq)]
pub enum Cmd {
    Break(Operand),
    Delete(Operand),
    Continue,
    ReverseContinue,
    Stepi(u64),
    ReverseStepi(u64),
    Regs,
    Examine(u64, usize),
    Where,
    Watch(u64, u64, Option<u32>),
    Unwatch(u64),
    Threads,
    RegsOf(u32),
    /// M58 B4: a frame-pointer backtrace of a thread (the current one when omitted).
    Bt(Option<u32>),
    /// M58 B5: move the cursor to position (n, k).
    Goto(usize, u64),
    /// M58 B5: the last write to `len` bytes at an address, symbol or global variable, before the cursor. `None`: 8 for
    /// an address or symbol, the variable's size for a variable.
    LastWrite(Operand, Option<u64>),
    /// M58 B6: how the run ended and every Rust panic, from the recording's start.
    Summary,
    /// M62 T3: a failure's cause in one command: the panic or crash, its place in the program's own code, and for a
    /// failing `assert_eq!` the last write to its left operand.
    Explain,
}

/// The non-empty, trimmed command segments of a script, in order. `break;;continue;` → the two
/// commands (empty segments skipped). Shared by `parse_script` and the executor so the echoed
/// text is exactly the source segment.
fn segments(script: &str) -> impl Iterator<Item = &str> {
    script.split(';').map(str::trim).filter(|s| !s.is_empty())
}

/// A guest address: hex, `0x`-prefix optional (the brief writes `<hex-addr>`). `zzz` → Err.
///
/// Still the parser for every operand M20 did **not** take symbols for (`watch`, `unwatch`, `x`) —
/// see `Operand` for why those were left alone.
fn parse_addr(tok: &str) -> Result<u64, String> {
    let hex = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
    u64::from_str_radix(hex, 16).map_err(|_| format!("bad hex address: {tok}"))
}

/// An unresolved `break`/`delete` operand: either a literal address or a symbol name (M20).
///
/// **Why the name is not resolved here.** `parse_script` runs to completion *before* `Exec::new`
/// opens the trace (S1), so the symbol table does not exist during parsing. Resolution therefore
/// happens at execution, in `Exec::addr_of`. The alternative — construct `Exec` first and parse
/// afterwards — would move every parse diagnostic behind VM setup, and this file deliberately
/// raises an over-long `x` span as a *parse* error "before any VM work" (see `MAX_EXAMINE_LEN`).
///
/// Only `break` and `delete` carry this. `watch`/`unwatch`/`x` keep `parse_addr` because a symbol
/// cannot supply their **length**: `nlist_64` has no size field (S5), and a watch of invented width
/// silently misses writes to the bytes it failed to cover. A uniform operand type across every
/// command would have been tidier and would have implied support that does not exist.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Operand {
    Addr(u64),
    Sym(String),
}

/// What names a pc: a function and the offset into it, and the system library it is in when it is not in the program.
#[derive(Debug, Default)]
struct PcName {
    function: Option<String>,
    offset: Option<u64>,
    library: Option<String>,
}

impl PcName {
    /// ` in name+0xoff`, then ` (library)` for a system library's function; ` in library` for a library address with
    /// no name; empty for nothing.
    fn text(&self) -> String {
        let off = self.offset.unwrap_or(0);
        match (&self.function, &self.library) {
            (Some(f), None) => format!(" in {f}+{off:#x}"),
            (Some(f), Some(l)) => format!(" in {f}+{off:#x} ({l})"),
            (None, Some(l)) => format!(" in {l}"),
            (None, None) => String::new(),
        }
    }
}

/// Classify a `break`/`delete` operand. **Total — never fails**, because an unknown name is not a
/// parse error under M20; it is a lookup that may find nothing at execution time.
///
/// The rule is ordered, and the order is the decision (S2):
/// 1. `0x`/`0X` prefix ⇒ address. Explicit prefix, explicit intent.
/// 2. Parses completely as hex ⇒ address. **This is the backward-compatibility guarantee**: every
///    script that worked before M20 parses identically after it.
/// 3. Otherwise ⇒ symbol name.
///
/// Rule 2 costs one thing, documented rather than hidden: a symbol literally named `deadbeef` is
/// unreachable, because that token is also valid hex. Mach-O C symbols carry a leading underscore
/// (M1), so `_deadbeef` lands on rule 3, and mangled Rust names are never all-hex. An escape sigil
/// is the additive follow-up if one is ever needed; M20 does not build it speculatively.
fn parse_operand(tok: &str) -> Operand {
    match tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
        Some(hex) => match u64::from_str_radix(hex, 16) {
            Ok(a) => Operand::Addr(a),
            Err(_) => Operand::Sym(tok.to_string()),
        },
        None => match u64::from_str_radix(tok, 16) {
            Ok(a) => Operand::Addr(a),
            Err(_) => Operand::Sym(tok.to_string()),
        },
    }
}

/// A byte length: decimal, or hex with a `0x` prefix. Capped at `MAX_EXAMINE_LEN` (a larger value
/// is a parse error, not a clamp — determinism over silent truncation).
fn parse_len(tok: &str) -> Result<usize, String> {
    let v = match tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => tok.parse::<usize>(),
    }.map_err(|_| format!("bad length: {tok}"))?;
    if v > MAX_EXAMINE_LEN {
        return Err(format!("length {v} exceeds max {MAX_EXAMINE_LEN}"));
    }
    Ok(v)
}

/// A repeat count for `stepi`/`reverse-stepi`: decimal, defaulting to 1 when omitted.
fn parse_count(tok: Option<&str>) -> Result<u64, String> {
    match tok {
        None => Ok(1),
        Some(t) => t.parse::<u64>().map_err(|_| format!("bad count: {t}")),
    }
}

/// Parse one trimmed, non-empty command segment. Unknown verb / bad operand → Err (the caller
/// turns that into exit 5). Extra trailing tokens are rejected (fail-loud over silent ignore).
fn parse_one(seg: &str) -> Result<Cmd, String> {
    let mut it = seg.split_whitespace();
    let verb = it.next().ok_or_else(|| "empty command".to_string())?;
    // Collect the operands so a trailing-garbage token can be rejected per command.
    let ops: Vec<&str> = it.collect();
    let expect_none = |cmd: Cmd, ops: &[&str]| -> Result<Cmd, String> {
        if ops.is_empty() { Ok(cmd) } else { Err(format!("`{verb}` takes no arguments")) }
    };
    match verb {
        "break"           => { one_operand(verb, &ops)?; Ok(Cmd::Break(parse_operand(ops[0]))) }
        "delete"          => { one_operand(verb, &ops)?; Ok(Cmd::Delete(parse_operand(ops[0]))) }
        "watch"           => {
            // Grammar: `watch <addr> [len] [thread <n>]` — `len` stays purely positional (as
            // before Task 8); `thread <n>` is a trailing keyword clause so it composes with an
            // omitted `len` without ambiguity (`ops[1]` is only ever read as a length when it is
            // NOT the literal `thread`).
            if ops.is_empty() || ops.len() > 4 {
                return Err(format!(
                    "`watch` takes <addr> [len] [thread <n>]; got {} operand(s)", ops.len()));
            }
            let addr = parse_addr(ops[0])?;
            let mut idx = 1;
            let len = if idx < ops.len() && ops[idx] != "thread" {
                let l = ops[idx].parse::<u64>().map_err(|_| format!("bad watch len: {}", ops[idx]))?;
                idx += 1;
                l
            } else {
                8u64
            };
            let thread = if idx < ops.len() {
                if ops[idx] != "thread" {
                    return Err(format!("unexpected token after watch operands: {}", ops[idx]));
                }
                idx += 1;
                let t = ops.get(idx).ok_or_else(|| "`thread` requires a thread id".to_string())?;
                idx += 1;
                Some(t.parse::<u32>().map_err(|_| format!("bad thread id: {t}"))?)
            } else {
                None
            };
            if idx != ops.len() {
                return Err("`watch` has trailing garbage after the thread id".to_string());
            }
            if !matches!(len, 1 | 2 | 4 | 8) {
                return Err(format!("watch len must be 1, 2, 4, or 8; got {len}"));
            }
            if addr % len != 0 {
                return Err(format!("watch address {addr:#x} must be {len}-byte aligned"));
            }
            Ok(Cmd::Watch(addr, len, thread))
        }
        "unwatch"         => { one_operand(verb, &ops)?; Ok(Cmd::Unwatch(parse_addr(ops[0])?)) }
        "summary"         => expect_none(Cmd::Summary, &ops),
        "explain"         => expect_none(Cmd::Explain, &ops),
        "continue"        => expect_none(Cmd::Continue, &ops),
        "reverse-continue"=> expect_none(Cmd::ReverseContinue, &ops),
        "stepi"           => { at_most_one(verb, &ops)?; Ok(Cmd::Stepi(parse_count(ops.first().copied())?)) }
        "reverse-stepi"   => { at_most_one(verb, &ops)?; Ok(Cmd::ReverseStepi(parse_count(ops.first().copied())?)) }
        "threads"         => expect_none(Cmd::Threads, &ops),
        "regs"            => {
            at_most_one(verb, &ops)?;
            match ops.first() {
                None => Ok(Cmd::Regs),
                Some(t) => Ok(Cmd::RegsOf(t.parse::<u32>()
                    .map_err(|_| format!("bad thread id: {t}"))?)),
            }
        }
        "where"           => expect_none(Cmd::Where, &ops),
        "bt"              => {
            at_most_one(verb, &ops)?;
            match ops.first() {
                None => Ok(Cmd::Bt(None)),
                Some(t) => Ok(Cmd::Bt(Some(t.parse::<u32>().map_err(|_| format!("bad thread id: {t}"))?))),
            }
        }
        "goto"            => {
            // `goto 3 5`, `goto (3, 5)` and `goto 3:5` are one command.
            let joined = ops.join(" ").replace(['(', ')', ',', ':'], " ");
            let nums: Vec<&str> = joined.split_whitespace().collect();
            if nums.len() != 2 { return Err("`goto` takes <n> <k>, (n, k) or n:k".to_string()); }
            let n = nums[0].parse::<usize>().map_err(|_| format!("bad landmark: {}", nums[0]))?;
            let k = nums[1].parse::<u64>().map_err(|_| format!("bad step: {}", nums[1]))?;
            if n == 0 { return Err("landmarks start at 1".to_string()); }
            Ok(Cmd::Goto(n, k))
        }
        "last-write"      => {
            if ops.is_empty() || ops.len() > 2 {
                return Err(format!("`last-write` takes <addr|symbol|variable> [len]; got {} operand(s)", ops.len()));
            }
            let len = match ops.get(1) {
                Some(l) => Some(l.parse::<u64>().map_err(|_| format!("bad watch len: {l}"))?),
                None => None,
            };
            if let Some(l) = len { check_watch_len(l)?; }
            let op = parse_operand(ops[0]);
            if let Operand::Addr(a) = &op { check_watch_align(*a, len.unwrap_or(8))?; }
            Ok(Cmd::LastWrite(op, len))
        }
        "x"               => {
            if ops.len() != 2 { return Err(format!("`x` takes <addr> <len>; got {} operand(s)", ops.len())); }
            Ok(Cmd::Examine(parse_addr(ops[0])?, parse_len(ops[1])?))
        }
        other             => Err(format!("unknown command: {other}")),
    }
}

/// The `last-write` line when an exec at landmark `n` comes before any write: the image that held the address is gone.
fn no_write_since_exec(addr: u64, n: usize) -> String { format!("no write to {addr:#x} since the exec at ({n}, 0)") }

fn check_watch_len(len: u64) -> Result<(), String> {
    if matches!(len, 1 | 2 | 4 | 8) { Ok(()) } else { Err(format!("watch len must be 1, 2, 4, or 8; got {len}")) }
}
fn check_watch_align(addr: u64, len: u64) -> Result<(), String> {
    if addr.is_multiple_of(len) { Ok(()) } else { Err(format!("watch address {addr:#x} must be {len}-byte aligned")) }
}

fn one_operand(verb: &str, ops: &[&str]) -> Result<(), String> {
    if ops.len() == 1 { Ok(()) } else { Err(format!("`{verb}` takes one operand; got {}", ops.len())) }
}
fn at_most_one(verb: &str, ops: &[&str]) -> Result<(), String> {
    if ops.len() <= 1 { Ok(()) } else { Err(format!("`{verb}` takes at most one operand; got {}", ops.len())) }
}

/// Parse a whole `;`-separated script into commands. All-or-nothing: any bad command aborts the
/// parse (so the CLI exits 5 before producing partial output).
pub fn parse_script(script: &str) -> Result<Vec<Cmd>, String> {
    segments(script).map(parse_one).collect()
}

/// Write one line (formatted content + `\n`), mapping any I/O error into the `run_script` error type.
fn line<W: Write>(out: &mut W, args: std::fmt::Arguments) -> Result<(), String> {
    out.write_fmt(args).map_err(|e| format!("write error: {e}"))?;
    out.write_all(b"\n").map_err(|e| format!("write error: {e}"))
}

/// What `resolve_nth` counts (M40 §3a). A watch hit is identified BY ADDRESS: the hardware's own
/// watchpoint stop, while single-stepping with `Watch`'s ranges armed. A breakpoint hit is
/// identified by pc membership in `Break`'s addresses, stepped with breakpoints DISARMED (armed,
/// one fires before retire at the current pc, forever).
enum HitKind<'a> { Watch(&'a [(u64, u64)]), Break(&'a [u64]) }

/// Replay window `n` from `(n, from_k)` and return the K of the `ordinal`-th (1-based) hit of
/// `kind`, checking that the instruction there is at `expect_pc` (the pc the scan saw). That check
/// makes a scan/resolver disagreement fail loud only when the disagreement lands on a DIFFERENT
/// instruction. An ordinal off by one among hits at the same pc — every hit of one breakpoint,
/// every run of one loop store — passes it and names the wrong run silently. Replaces M3's
/// `resolve_hit_k`, which matched a watch hit BY PC: a store that ran on other addresses first
/// resolved to an earlier run that never wrote the watched range (t0 M6/M7: rung 8's `continue`
/// landed 1.7 M instructions early). Deterministic; runs on its own transient session, so the
/// caller must hold NO other live session (one VM per process).
fn resolve_nth(trace: &Path, cache: &mut CheckpointCache, n: usize, from_k: u64, kind: HitKind,
               ordinal: u64, expect_pc: u64) -> Result<u64, String> {
    debug_assert!(ordinal >= 1, "ordinals are 1-based");
    let mut s = checkpointed_seek(trace, cache, n, from_k)?;
    let (mut k, mut seen) = (from_k, 0u64);
    let found = |s: &ReplaySession, k: u64| -> Result<u64, String> {
        if s.pc() == expect_pc { Ok(k) } else { Err(format!(
            "resolve hit #{ordinal} in window {n}: the scan saw pc {expect_pc:#x}, the resolver reached {:#x} at K={k}",
            s.pc())) }
    };
    match kind {
        HitKind::Break(addrs) => loop {
            if addrs.contains(&s.pc()) {
                seen += 1;
                if seen == ordinal { return found(&s, k); }
            }
            // M41 R7: name what was searched. The step is one instruction per call, so its own
            // "window N ends after 0 instruction(s)" read like a window length and was not one
            // (M41 t0 M2).
            s.step_insns(1).map_err(|e| if e.contains("ends after") {
                format!("resolve breakpoint hit #{ordinal} in window {n}: the window ended after {seen} hit(s) at K={k}")
            } else {
                format!("resolve breakpoint hit #{ordinal} in window {n}: {e}")
            })?;
            k += 1;
        },
        HitKind::Watch(ranges) => {
            s.arm_watchpoints(ranges);
            loop {
                match s.step_watched().map_err(|e| format!("resolve watch hit #{ordinal} in window {n}: {e}"))? {
                    Stepped::Retired => k += 1,
                    Stepped::Watch => {
                        seen += 1;
                        if seen == ordinal { return found(&s, k); }
                        s.clear_watchpoints(); // step over this earlier hit in place, then re-arm
                        s.step_insns(1).map_err(|e| format!("resolve watch hit #{ordinal} in window {n}: {e}"))?;
                        s.arm_watchpoints(ranges);
                        k += 1;
                    }
                    Stepped::AtTrap => return Err(format!(
                        "resolve watch hit #{ordinal} in window {n}: the window ended after {seen} hit(s) at K={k}")),
                }
            }
        }
    }
}

/// The armed watch range containing `far` (exact byte); else the range overlapping `far`'s aligned
/// doubleword (FAR may report the comparator base — spike F4b); else (M40) the first range
/// intersecting `far`'s naturally aligned 64-byte block. The Arm ARM bounds a watchpoint's FAR: for
/// `DC ZVA` it is any address in the zeroed block (64 bytes here), and for any other store it lies in
/// a naturally aligned block, no larger than the `DC ZVA` block, that contains a watched address the
/// store wrote. So a store that really wrote a watched range reports a FAR in that range's 64-byte
/// block (rung 8: FAR `…ac0` for a watched `…ac8`, t0 M5), and a FAR in any other block cannot have
/// come from one. With two armed ranges in one block this names the first, which may not be the one
/// written. Else `far` itself (honest fallback). Deterministic: `ws` is sorted, first match wins. The
/// third rule runs only where the first two missed, so no output they got right changes.
fn watched_of(ws: &[(u64, u64)], far: u64) -> u64 {
    let blk = far & !63;
    ws.iter().find(|&&(a, l)| far >= a && far < a + l)
        .or_else(|| ws.iter().find(|&&(a, l)| { let d = far & !7; d < a + l && a < d + 8 }))
        .or_else(|| ws.iter().find(|&&(a, l)| a < blk + 64 && blk < a + l))
        .map(|&(a, _)| a)
        .unwrap_or(far)
}

/// M41 §3b: where a hit sits within one coordinate (n, k), in the order the hardware produces them.
/// Hits are totally ordered by `(n, k, Phase)`; the debugger's cursor is such a triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    /// A syscall's recorded write to a watched range. Only at k = 0: the event that ended window
    /// n − 1 wrote it before the instruction at (n, 0) runs.
    Sys,
    /// The instruction at (n, k) is about to execute and its address is a breakpoint. Also every
    /// ARRIVAL's phase (spec R4, gdb's rule): a breakpoint at the pc you stand on is reported in
    /// neither direction, and a watched store you stepped up to still fires going forward.
    Bp,
    /// That instruction's store to a watched range, stopped pre-retire. Also a TERMINAL's phase
    /// (R18, `park_at_terminal`): the end of the recording sits after every hit.
    Watch,
}

/// M43 §3b: what one motion did, alongside the lines it printed. The script CLI ignores it; the
/// gdb-remote server reports it.
#[derive(Debug)]
pub(crate) enum Halt {
    /// Parked on a breakpoint, (n, k, Bp). `pc()` is its address.
    Break,
    /// A store to a watched range, parked pre-retire, (n, k, Watch).
    Watch { watched: u64 },
    /// M43 §3d: `step_thread` stepped a store to a watched range; it retired, (n, k + 1, Bp).
    WatchStepped { watched: u64 },
    /// A syscall's recorded write to a watched range, (n, 0, Sys); `thread` wrote it.
    WatchSys { watched: u64, thread: u32 },
    /// The recording's end (exit, crash, fatal signal), parked at (T, K_f, Watch) (M41 R18).
    Terminal(ReplayReport),
    /// `reverse-continue` found nothing before the cursor, which did not move.
    NoEarlierHit,
    /// M54 §3i (C6): a motion reached an `Exec` landmark and stopped on it, parked at `(n, 0)`, the new
    /// image's entry, with `path` the one the program passed.
    Exec { path: Vec<u8> },
    /// A step completed.
    Stepped,
    /// `reverse-stepi` stopped at (1, 0).
    AtStart,
    /// The step did not move the thread, with the reason. Nothing moved for `stepi`'s window end or
    /// fault, or for `step_thread`'s thread that is not live (M43 §3d rule 1, as M44 B6(b) leaves
    /// it). For `step_thread`'s trap that returns to itself, the cursor crossed the event and only
    /// the pc stayed. For its run until the thread is current that reached the recording's end on
    /// another thread first (M44 Ruling T12-a), the cursor is parked at the terminal and the thread
    /// did not run again (a blocked step's thread ran only the trap it blocked in).
    Refused(String),
    /// M44 B3: `step_thread`'s thread exited in the step's crossing, parked at (n, 0, Sys), the
    /// crossing's own position (Ruling FW-b). Nothing runs it again, so the step ends at that
    /// boundary instead of at the end of the recording.
    ThreadExited { thread: u32 },
    /// M44 B6(a): a step of `thread` that blocked was ended by another thread's hit (`by`), parked
    /// at that hit exactly as `continue` parks it (`Break`, `Watch`, `WatchSys` above). The server
    /// re-parks and reports it as it does `continue`'s (Ruling T11-a).
    StepInterrupted { thread: u32, by: u32, hit: Hit },
}

/// M44 B6(a): the hits a step's run until its thread is current can end on, as `StepInterrupted`
/// carries them. Exactly `continue`'s three hit stops, so nothing else can be carried.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Hit {
    Break,
    Watch { watched: u64 },
    WatchSys { watched: u64 },
}

/// The scripted-debugger executor. Holds the cursor P = (`n`, `k`, `phase`) (M41 §3b) and at most ONE
/// live `ReplaySession` parked exactly at (`n`, `k`) (one VM per process → every command that MOVES
/// drops the old session before seeking a fresh one). `breakpoints` is kept sorted + deduped (≤ 6,
/// enforced by `break`) so the hardware-slot assignment and any iteration are deterministic.
///
/// M67: an `Exec` is one recording's debugger, and a command can hold several (`beside`), of which at most one has a live session
/// (`release` and `resume`). What the command has learned about the run's recordings is in `run`, shared by all of them.
pub(crate) struct Exec {
    trace: Rc<Path>,
    /// M67: the recordings of this run that the command has looked at: each decoded once, its stream index replayed once.
    run: Shared,
    session: Option<ReplaySession>,
    n: usize,
    k: u64,
    breakpoints: Vec<u64>,
    /// Armed watch ranges (addr, len, optional thread scope), sorted by addr + deduped (≤ 4: one
    /// per DBGWVR slot). The thread scope (M15 Task 8) is a pure debugger-side filter — the
    /// hardware slot itself stays global — checked at each hit site via `watch_thread_matches`.
    watches: Vec<(u64, u64, Option<u32>)>,
    /// M41: the cursor's phase at (n, k) — see `Phase`. `continue` answers the first hit after
    /// (n, k, phase), `reverse-continue` the last one before it. Replaces M5's `last_watch_hit`,
    /// which was `phase == Watch` in disguise. Every position at one (n, k) is the same machine
    /// state (before the instruction at (n, k); a watch stop is pre-retire), so no session encodes
    /// the phase.
    phase: Phase,
    cache: CheckpointCache,
    /// M54 §3i: every image's symbols, one per epoch: epoch 0's built ONCE per session from the
    /// recording's opening snapshot (M19, below), and epoch k's from the k-th `Event::Exec`'s slices
    /// (`Symbols::from_exec`, C8). The epoch of a position is the last one whose `first_event` is
    /// before the position's landmark count (`epoch_of`), so a position at an exec stop is the new
    /// image's and the svc before it the old one's.
    ///
    /// M19: address → name, built ONCE per session from the recording's opening snapshot.
    ///
    /// Preserves this module's bit-reproducibility contract (see the file header): the names derive
    /// from *guest state* — the `__LINKEDIT` bytes the snapshot already carries — not from a host
    /// path, the host's own symbols, or anything timing- or iteration-order-dependent. An empty
    /// table (static guest, stripped binary) simply formats every address as bare hex.
    epochs: Vec<(Epoch, Symbols)>,
    /// M58 B2: readable names, one lazy cache per epoch (exec epochs have different images).
    readables: Vec<crate::demangle::Readable>,
    /// M58 B3: file and line, one lazy `SourceMap` per epoch, built on the first pc that needs one so a session
    /// that never asks for a line never runs `atos`. Host-derived and never written into a trace.
    sources: std::cell::RefCell<Vec<Option<crate::source::SourceMap>>>,
    /// M58 B3: epoch 0's candidate paths for its program, read from the opening start stack.
    start_cands: Vec<String>,
    /// M63b: the recording's recorded children (direct ones), read on the first `summary` or `explain` and kept.
    children: Option<Vec<crate::childsum::Child>>,
    /// M66 D9: whether the program that started this recording's process killed it (`ending::killed_given`), read on the
    /// first stop at the end of a recording without one and kept.
    killed: Option<Option<(std::path::PathBuf, usize)>>,
    /// M65 D9: set while a `last-write` runs as the sender-side half of another, which then follows no further
    /// connection: a relay reports its own `received` and `sent` and nests no deeper.
    nested: bool,
    /// M67: this recording was opened `beside` the one the user opened, by a crossing into it. What it says about its own positions
    /// names the recording, because they are not the ones the user's command is in.
    beside: bool,
}

impl Exec {
    /// Open at the recording start: P = (1, 0), the first landmark's window, step 0.
    pub(crate) fn new(trace: &Path) -> Result<Self, String> {
        Self::open(trace, Recordings::shared(), CHECKPOINT_BYTE_BUDGET)
    }

    /// M67: another recording of the same run, opened at its start, with a quarter of this one's checkpoint budget. It shares what
    /// the command has learned about the run's recordings, so one this command has decoded is not decoded again. The caller has
    /// released its own session first: a process holds one VM, so one that did not is a bug in retrace, which is the banner and exit 70.
    pub(crate) fn beside(&self, trace: &Path) -> Result<Exec, String> {
        assert!(self.session.is_none(), "a recording was opened beside one that still holds its session");
        let mut other = Self::open(trace, self.run.clone(), BESIDE_CHECKPOINT_BYTE_BUDGET)?;
        other.beside = true;
        Ok(other)
    }

    /// M67: give up the VM and keep everything else: the cursor, the armed stops and what is known about the symbols. A live session
    /// is always hit-clean between commands, so nothing in it is lost. `resume` takes it back.
    pub(crate) fn release(&mut self) { self.session = None; }

    /// M67: the session back at the cursor `release` left: the same position, thread and phase, with the same stops armed (they are
    /// the executor's, and a session is armed only while a motion runs). A session that is live is already there.
    pub(crate) fn resume(&mut self) -> Result<(), String> {
        if self.session.is_some() { return Ok(()); }
        let at = (self.n, self.k, self.phase);
        self.recover(at)
    }

    fn open(trace: &Path, run: Shared, byte_budget: usize) -> Result<Self, String> {
        // The decode is the run's: a recording the command has opened before is not read again, and one that failed to open says
        // the same words as the first time without being tried again.
        let decoded = run.borrow_mut().decoded(trace)?;
        let mut cache = CheckpointCache::for_trace(trace, decoded, byte_budget, CHECKPOINT_COST_GATE_STEPS);
        // M66 (D9), withdrawing M50's R5: a recording without an ending (it stopped at a wall, its recorder was
        // killed, or its program killed it) opens like any other, for `debug` and `gdbserver` alike, whose records
        // are intact; it ends where its records end, and says how (`ended`).
        let session = checkpointed_seek(trace, &mut cache, 1, 0)?;
        let trace: Rc<Path> = Rc::from(trace);
        // M19: build the symbol table from the OPENING snapshot, once. It is the image as loaded,
        // which is what every pc in the session refers to. Any failure here — unreadable trace, no
        // Snapshot, stripped binary — yields an empty table and bare-hex output rather than an
        // error: symbolication is presentation, and must never be able to fail a debug session.
        // M40: from the cache's one decode, not a second read of the file.
        let epochs = cache.decoded(&trace).ok().map(|t| {
            let ev = t.events();
            exec_epochs(ev).into_iter().map(|e| {
                let syms = if e.first_event == 0 {
                    ev.iter().find_map(|x| match x {
                        retrace_trace::Event::Snapshot { mem, .. } => Some(Symbols::from_snapshot(mem)),
                        _ => None,
                    }).unwrap_or_default()
                } else { Symbols::from_exec(&e.image, &e.dylinker) };
                (e, syms)
            }).collect::<Vec<_>>()
        }).unwrap_or_default();
        let readables = epochs.iter().map(|(_, s)| crate::demangle::Readable::new(s)).collect();
        let start_cands = crate::image::start_candidates(&session);
        let sources = std::cell::RefCell::new((0..epochs.len().max(1)).map(|_| None).collect());
        Ok(Exec {
            trace, run, session: Some(session), n: 1, k: 0,
            breakpoints: Vec::new(), watches: Vec::new(), phase: Phase::Bp, cache, readables, epochs,
            sources, start_cands, children: None, killed: None, nested: false, beside: false,
        })
    }

    /// M19: `"  in _child+0x30"` for an address that resolves, or the empty string for one that does
    /// not.
    ///
    /// **Appended at end of line, never inserted after the address.** Every pc in this file is
    /// already matched by existing assertions that read up to whatever follows it — `crashy_cli`
    /// greps `"guest crashed: pc={pc:#x} far=..."`, `debug_cli` greps `"hit 0x{pc:x} at ("` — so an
    /// insertion would break them for no gain. A suffix leaves every one of those substrings
    /// intact, which is why this returns an annotation rather than a replacement for the address.
    fn annot(&self, n: usize, addr: u64) -> String {
        match self.syms_at(n).resolve(addr) {
            Some((raw, 0)) => format!("  in {}", self.readable_at(n, raw)),
            Some((raw, off)) => format!("  in {}+{off:#x}", self.readable_at(n, raw)),
            None => retrace_core::symbols::system_symbol(addr).map_or_else(String::new, |s| format!("  in {}", s.describe())),
        }
    }

    /// What names `pc` in the epoch at `n`: the program's own symbol (readable), else a system library's function
    /// and the library, for a pc in the shared cache. `offset` is into the function, and is `None` with it.
    fn pc_name(&self, n: usize, pc: u64) -> PcName {
        if let Some((raw, off)) = self.syms_at(n).resolve(pc) {
            return PcName { function: Some(self.readable_at(n, raw)), offset: Some(off), library: None };
        }
        match retrace_core::symbols::system_symbol(pc) {
            Some(s) => PcName { offset: s.name.as_ref().map(|_| s.offset), function: s.name, library: Some(s.library) },
            None => PcName::default(),
        }
    }

    /// M54 §3i: the index of the epoch a position that has consumed `n` landmarks is in.
    pub(crate) fn epoch_of(&self, n: usize) -> usize {
        self.epochs.iter().rposition(|(e, _)| e.first_event < n).unwrap_or(0)
    }

    /// The epoch the cursor is in.
    pub(crate) fn epoch_index(&self) -> usize { self.epoch_of(self.n) }

    /// How many epochs the recording holds: one more than its execs.
    pub(crate) fn epoch_count(&self) -> usize { self.epochs.len().max(1) }

    /// The symbols of the epoch at landmark count `n`. Empty when the trace could not be decoded.
    fn syms_at(&self, n: usize) -> &Symbols {
        self.syms_at_inner(n)
    }

    /// M58 B2: the readable form of a raw symbol name in the epoch at `n` (the raw name when none).
    fn readable_at(&self, n: usize, raw: &str) -> String {
        match self.readables.get(self.epoch_of(n)) { Some(r) => r.name(raw), None => raw.to_string() }
    }

    /// M58 B2: `Symbols::format` with the readable name.
    fn format_at(&self, n: usize, addr: u64) -> String {
        match self.syms_at(n).resolve(addr) {
            Some((raw, 0)) => format!("{addr:#x} ({})", self.readable_at(n, raw)),
            Some((raw, off)) => format!("{addr:#x} ({}+{off:#x})", self.readable_at(n, raw)),
            None => format!("{addr:#x}"),
        }
    }

    fn syms_at_inner(&self, n: usize) -> &Symbols {
        static EMPTY: std::sync::OnceLock<Symbols> = std::sync::OnceLock::new();
        match self.epochs.get(self.epoch_of(n)) { Some((_, s)) => s, None => EMPTY.get_or_init(Symbols::default) }
    }

    /// M54 §3i: the path of the exec whose landmark has just been consumed at count `n`: the exec
    /// stop `(n, 0)`, the first position of the epoch it began. `None` for any other landmark.
    fn exec_at(&self, n: usize) -> Option<&[u8]> {
        self.epochs.iter().skip(1).find(|(e, _)| e.first_event + 1 == n).map(|(e, _)| e.path.as_slice())
    }

    /// M54 §3i, T6-e: whether the cursor stands on an exec stop, `(n, 0)` of an exec landmark, where
    /// any move backward would leave the new epoch for the old one.
    pub(crate) fn at_exec_stop(&self) -> bool { self.k == 0 && self.exec_at(self.n).is_some() }

    /// Whether the event that ends window `n` (the trap at its end) is an exec.
    fn exec_ahead(&self, n: usize) -> bool { self.exec_at(n + 1).is_some() }

    /// M54 §3i (C6): stop on the exec landmark just crossed, if landmark count `n` is one. Prints the
    /// line, parks the cursor at `(n, 0)` as an arrival (R4: a breakpoint at the new image's entry is
    /// not reported on top of it), and leaves the live session hit-clean.
    fn exec_stop<W: Write>(&mut self, n: usize, out: &mut W) -> Result<Option<Halt>, String> {
        let Some(path) = self.exec_at(n).map(<[u8]>::to_vec) else { return Ok(None) };
        line(out, format_args!("exec {} at ({n}, 0)", String::from_utf8_lossy(&path)))?;
        self.sess_mut().clear_breakpoints();
        self.sess_mut().clear_watchpoints();
        (self.n, self.k, self.phase) = (n, 0, Phase::Bp);
        Ok(Some(Halt::Exec { path }))
    }

    pub(crate) fn sess(&self) -> &ReplaySession { self.session.as_ref().expect("live session") }

    /// M66 (D9): how the recording ends when `outcome` is where it stops without an ending; `None` for an exit, a crash
    /// or a fatal signal. The landmark it names is the recording's own count, the one `replay`'s line names. The
    /// decision is `ending::ended_with`'s, which `replay` and the gdbserver use too.
    pub(crate) fn ended_of(&mut self, outcome: &Outcome) -> Option<crate::ending::Ended> {
        if matches!(outcome, Outcome::Exit { .. } | Outcome::Crash { .. } | Outcome::Signal { .. }) { return None; }
        let own = self.cache.decoded(&self.trace).ok()?;
        // The parent's recording is read once per session, not at every stop at the end.
        if self.killed.is_none() {
            self.killed = Some(crate::ending::killed_given(&self.trace, &own, &self.run));
        }
        crate::ending::ended_with(outcome, self.killed.clone().flatten(), own.events().len())
    }

    /// M66 (D9): `ended_of`'s text, for the gdb-remote server's stop at a terminal it has just parked on.
    pub(crate) fn ended_text(&mut self, outcome: &Outcome) -> Option<String> {
        self.ended_of(outcome).map(|e| e.how())
    }
    /// M43: the cursor `(n, k, phase)` (M41 §3b), for the gdb-remote server.
    pub(crate) fn cursor(&self) -> (usize, u64, Phase) { (self.n, self.k, self.phase) }
    fn sess_mut(&mut self) -> &mut ReplaySession { self.session.as_mut().expect("live session") }

    /// Drop the current session (freeing its VM) and seek a fresh one parked at (n, k), which is
    /// therefore breakpoint-clean. Updates the position coordinate, and resets the cursor's phase to
    /// `Bp`: an arrival (R4). A caller that parks on a hit or a terminal, or that did not move, sets
    /// it after.
    fn reseek(&mut self, n: usize, k: u64) -> Result<(), String> {
        self.session = None; // free the old VM BEFORE opening a new one
        self.session = Some(checkpointed_seek(&self.trace, &mut self.cache, n, k)?);
        self.n = n;
        self.k = k;
        self.phase = Phase::Bp; // an arrival (R4); a hit's or a terminal's park sets its phase after
        Ok(())
    }

    /// M43 §3b: re-seek to a saved cursor, restoring its phase. `reseek` drops whatever session
    /// exists (armed, moved, or none, t0 R2) and seeks a fresh, breakpoint-clean one, so one call
    /// undoes every state an `Err` can leave. The gdb-remote server calls it after every failed
    /// motion. The script CLI does not, because an `Err` ends the script.
    pub(crate) fn recover(&mut self, at: (usize, u64, Phase)) -> Result<(), String> {
        self.reseek(at.0, at.1)?;
        self.phase = at.2;
        Ok(())
    }

    /// M43 §3c: set the cursor's phase without moving (a reverse store watch becomes `Bp`).
    pub(crate) fn set_phase(&mut self, phase: Phase) { self.phase = phase; }

    /// M65 D9: the system call event at index `idx` of the recording: its number and arguments.
    fn syscall_event(&mut self, idx: usize) -> Option<(u64, [u64; 8])> {
        let t = self.cache.decoded(&self.trace).ok()?;
        match t.events().get(idx)? { retrace_trace::Event::Syscall { num, args, .. } => Some((*num, *args)), _ => None }
    }

    /// M43 §3c: park just before the event that ends window `n − 1`, at its trap, which is where a
    /// reverse syscall-watch stop belongs: before the write. `n ≥ 2` always (landmark 1's write
    /// lands at (2, 0)).
    pub(crate) fn park_before_event(&mut self, n: usize) -> Result<(), String> {
        debug_assert!(n >= 2, "a syscall write at ({n}, 0) has no event before it");
        let len = self.probe_window_len(n - 1)?;
        self.reseek(n - 1, len) // phase Bp: an arrival
    }

    /// M43 §3f: the armed watches, `(addr, len)`, so the server can tell a re-inserted `Z2` from a
    /// conflicting one.
    pub(crate) fn watches(&self) -> impl Iterator<Item = (u64, u64)> + '_ { self.watches.iter().map(|&(a, l, _)| (a, l)) }

    /// Window length of landmark `n`, memoized in the checkpoint cache (measured on a transient
    /// probe session at most once per landmark per debug session). Drops the live session first —
    /// even a memo hit re-establishes it cheaply via the position cache; the caller re-seeks via
    /// `reseek`.
    fn probe_window_len(&mut self, n: usize) -> Result<u64, String> {
        self.session = None; // free the live VM before any probe (one VM per process)
        self.cache.window_len(&self.trace, n)
    }

    fn exec<W: Write>(&mut self, cmd: &Cmd, out: &mut W) -> Result<(), String> {
        match cmd {
            Cmd::Break(op)        => { let a = self.addr_of(op)?; self.cmd_break(a, out) }
            Cmd::Delete(op)       => { let a = self.addr_of(op)?; self.cmd_delete(a, out) }
            // M43 §3b: a motion's `Halt` is for the gdb-remote server. The script has printed it.
            Cmd::Continue         => self.cmd_continue(out).map(|_| ()),
            Cmd::ReverseContinue  => self.cmd_reverse_continue(out).map(|_| ()),
            Cmd::Stepi(count)     => self.cmd_stepi(*count, out).map(|_| ()),
            Cmd::ReverseStepi(c)  => self.cmd_reverse_stepi(*c, out).map(|_| ()),
            Cmd::Regs             => self.cmd_regs(out),
            Cmd::Examine(a, len)  => self.cmd_examine(*a, *len, out),
            Cmd::Where            => self.cmd_where(out),
            Cmd::Watch(a, l, t)   => self.cmd_watch(*a, *l, *t, out),
            Cmd::Unwatch(a)       => self.cmd_unwatch(*a, out),
            Cmd::Threads          => self.cmd_threads(out),
            Cmd::RegsOf(tid)      => self.cmd_regs_of(*tid, out),
            Cmd::Bt(tid)          => self.cmd_bt(*tid, out).map(|_| ()),
            Cmd::Goto(n, k)       => self.cmd_goto(*n, *k, out),
            Cmd::LastWrite(op, l) => self.cmd_last_write(op, *l, out).map(|_| ()),
            Cmd::Summary          => self.cmd_summary(out).map(|_| ()),
            Cmd::Explain          => self.cmd_explain(out).map(|_| ()),
        }
    }

    /// M20: turn a `break`/`delete` operand into an address, resolving a symbol name against the
    /// session's table. Runs at **execution** because the table does not exist at parse time (S1).
    ///
    /// The three cases are the milestone's whole contract:
    ///
    /// - **no match** → error. Never a fallback to reinterpreting the token as hex: that would turn
    ///   a typo into a breakpoint at a wrong-but-valid address, which is precisely the silent
    ///   wrongness this design is arranged against.
    /// - **one match** → use it.
    /// - **many** → error, **listing the addresses**. Real input reaches this: dyld's arm64e slice
    ///   binds 14 names to more than one address and `___Block_byref_object_copy_` alone has 13 of
    ///   them (S4), so this is not a defensive branch, and a message that only
    ///   said "ambiguous" would leave the user with no way forward. The addresses are exactly what
    ///   M19 taught this debugger to print, so the error hands back something re-issuable as
    ///   `break 0x…`.
    ///
    /// This does not contradict M19's "symbolication may never fail a session": there, a missing
    /// *name* costs nothing because the debugger is only printing. Here a missing *address* means
    /// there is no command to carry out.
    /// Every address the symbol `name` has in the cursor's epoch, by its readable or raw name.
    fn sym_hits(&self, name: &str) -> Vec<u64> {
        match self.readables.get(self.epoch_of(self.n)) {
            Some(r) => r.lookup(self.syms_at(self.n), name),
            None => self.syms_at(self.n).addrs_of(name),
        }
    }

    fn addr_of(&self, op: &Operand) -> Result<u64, String> {
        match op {
            Operand::Addr(a) => Ok(*a),
            Operand::Sym(name) => {
                let hits = self.sym_hits(name);
                match hits.len() {
                    0 => Err(format!("no symbol \"{name}\"")),
                    1 => Ok(hits[0]),
                    n => {
                        let list = hits.iter().map(|a| format!("{a:#x}"))
                            .collect::<Vec<_>>().join(", ");
                        Err(format!("\"{name}\" is ambiguous: {n} addresses ({list}) — \
                                     re-issue with the one you meant"))
                    }
                }
            }
        }
    }

    pub(crate) fn cmd_break<W: Write>(&mut self, addr: u64, out: &mut W) -> Result<(), String> {
        if let Err(i) = self.breakpoints.binary_search(&addr) {
            if self.breakpoints.len() >= 6 {
                return Err("cannot arm more than 6 breakpoints (hardware limit: DBGBVR0-5)".into());
            }
            self.breakpoints.insert(i, addr); // sorted + deduped (≤ 6: one per DBGBVR slot)
        }
        // M20 symbolicates this echo, deliberately extending M19's pc-bearing-lines-only rule by
        // one line: when the operand itself can be a name, confirming what it resolved to IS the
        // feedback, and it makes the ambiguity error above actionable. Safe by inspection — both
        // existing assertions on this line use `contains("breakpoint at 0x…")`, never `ends_with`,
        // which is the check M19's four broken assertions earned.
        line(out, format_args!("breakpoint at {}", self.format_at(self.n, addr)))
    }

    pub(crate) fn cmd_delete<W: Write>(&mut self, addr: u64, out: &mut W) -> Result<(), String> {
        if let Ok(i) = self.breakpoints.binary_search(&addr) {
            self.breakpoints.remove(i);
        }
        line(out, format_args!("deleted {addr:#x}"))
    }

    /// Task 8 fix round 1: re-`watch`ing an address that is ALREADY armed is a fail-loud usage
    /// error, not a silent no-op. Before this fix the echo unconditionally printed the
    /// just-requested `len`/`thread` while the STORED entry (what `arm_watchpoints` and
    /// `watch_thread_matches` actually consult) was left untouched on a duplicate — a scope
    /// change is exactly what this task exists to make real, so a watch that CLAIMS to be scoped
    /// while the filter keeps letting every thread through is the one failure mode this file
    /// cannot tolerate silently. Consistent with this file's other watch-arming failures (the
    /// 4-slot cap just below, the len/alignment checks in `parse_one`): explicit `Err`, not a
    /// partial or implicit mutation of already-armed state. `unwatch` first to change a watch.
    pub(crate) fn cmd_watch<W: Write>(&mut self, addr: u64, len: u64, thread: Option<u32>, out: &mut W) -> Result<(), String> {
        match self.watches.binary_search_by_key(&addr, |&(a, _, _)| a) {
            Err(i) => {
                if self.watches.len() >= 4 {
                    return Err("cannot arm more than 4 watchpoints (hardware limit: DBGWVR0-3)".into());
                }
                self.watches.insert(i, (addr, len, thread));
            }
            Ok(_) => return Err(format!(
                "{addr:#x} is already watched; `unwatch {addr:#x}` before re-arming it with a \
                 different len or thread scope")),
        }
        match thread {
            Some(t) => line(out, format_args!("watch at {addr:#x} len {len} thread {t}")),
            None    => line(out, format_args!("watch at {addr:#x} len {len}")),
        }
    }

    pub(crate) fn cmd_unwatch<W: Write>(&mut self, addr: u64, out: &mut W) -> Result<(), String> {
        if let Ok(i) = self.watches.binary_search_by_key(&addr, |&(a, _, _)| a) {
            self.watches.remove(i);
        }
        line(out, format_args!("unwatched {addr:#x}"))
    }

    /// Whether a hardware/syscall watch hit at `addr` by `thread` should be reported to the user:
    /// true when that watch has no scope, or the scope equals `thread`. The `_ => true` arm is a
    /// deliberate fail-OPEN, not merely a defensive default: `watched_of`'s own `far`-fallback
    /// (`.unwrap_or(far)`, used when `far` lands outside every armed range's exact bytes, its aligned
    /// doubleword, AND its 64-byte block) CAN hand this function an address genuinely absent from
    /// `self.watches` — a hit whose owning watch is unknown. Suppressing an unattributable hit would
    /// be a worse failure than showing an unscoped one: this function chooses to report it rather than
    /// risk silently hiding a real write.
    fn watch_thread_matches(&self, addr: u64, thread: u32) -> bool {
        match self.watches.iter().find(|&&(a, _, _)| a == addr) {
            Some(&(_, _, Some(scope))) => scope == thread,
            _ => true,
        }
    }

    fn cmd_regs<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        let dump = self.sess().dbg_regs();
        line(out, format_args!("{dump}"))
    }

    /// M15: one line per `ThreadSummary`, `*` marking the thread currently on the vCPU. Exited
    /// threads stay in the table (see `thread_summaries`'s doc) and are listed too — the debugger's
    /// user wants to see them, not have them silently drop off.
    fn cmd_threads<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        for t in self.sess().thread_summaries() {
            let marker = if t.is_current { "*" } else { " " };
            line(out, format_args!("{marker} thread {}: {:?}", t.tid, t.state))?;
        }
        Ok(())
    }

    /// M15: a specific thread's register dump, including a BLOCKED (non-current) one. `dbg_regs_of`
    /// returns `None` for an out-of-range id — that is a bad script input, not an internal bug, so it
    /// becomes an `Err` here (a usage error the CLI reports and exits 5 on, same as `break`'s 6-slot
    /// limit), never a panic on an unwrap.
    fn cmd_regs_of<W: Write>(&mut self, tid: u32, out: &mut W) -> Result<(), String> {
        // `tid` is u32 because that is what the CLI parses; the session's hooks take `usize`,
        // matching `Box_`. One cast, at the boundary where the u32 actually comes from.
        match self.sess().dbg_regs_of(tid as usize) {
            Some(dump) => line(out, format_args!("{dump}")),
            None => Err(format!("no such thread: {tid}")),
        }
    }

    /// M58 B4: `bt [tid]`. A frame-pointer walk of `tid` (default: the current thread) from its own registers:
    /// `ThreadCtx` is the live vCPU for the current thread and the saved context for any other.
    ///
    /// Whether `lr` is frame 1 is `unwind::walk`'s rule: `at_entry` (pc at offset 0 of its symbol, or at offset 4
    /// right after a `pacibsp`/`paciasp`), or `lr` differs from the record's return address at `fp` and does not
    /// point back into pc's own function. That covers a frameless leaf, a pc between `sub sp` and `stp`, and a
    /// syscall stub's `svc`. A leaf whose caller's own `lr`-equal record cannot be told apart is the residual limit.
    ///
    /// Frames from index 1 are return addresses: printed as such, but symbol and line are looked up at `pc - 4`, the
    /// call. One `atos` call covers every frame. Returns the JSON fields `frames` and, when there is one, `source_note`.
    fn cmd_bt<W: Write>(&mut self, tid: Option<u32>, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        let tid = tid.unwrap_or_else(|| self.sess().current_thread());
        let ctx = self.sess().thread_ctx(tid as usize).ok_or_else(|| format!("no such thread: {tid}"))?;
        let (pc, fp, lr) = (ctx.regs.pc, ctx.regs.x[29], ctx.regs.x[30]);
        let n = self.n;
        let at_entry = match self.syms_at(n).resolve(pc) {
            Some((_, 0)) => true,
            Some((_, 4)) => self.sess().read_mem(pc - 4, 4)
                .is_some_and(|b| matches!(u32::from_le_bytes([b[0], b[1], b[2], b[3]]), 0xd503_237f | 0xd503_233f)),
            _ => false,
        };
        let frames = {
            let sess = self.sess();
            let read = |a: u64| -> Option<(u64, u64)> {
                let b = sess.read_mem(a, 16)?;
                Some((u64::from_le_bytes(b[..8].try_into().ok()?), u64::from_le_bytes(b[8..].try_into().ok()?)))
            };
            // Same function as pc: the same resolved symbol, or, when either is unresolved (shared-cache stubs),
            // an address below pc within a small window.
            let syms = self.syms_at(n);
            let here = syms.resolve(pc).map(|(r, _)| r);
            let same_fn = |a: u64| match (here, syms.resolve(a)) {
                (Some(h), Some((r, _))) => h == r,
                _ => a < pc && pc - a < 0x400,
            };
            crate::unwind::walk(pc, fp, lr, at_entry, same_fn, read, crate::unwind::MAX_FRAMES)
        };
        // Where each frame is looked up: its pc for frame 0, the call (pc - 4) for a return address.
        let probes: Vec<u64> = frames.iter().enumerate().map(|(i, f)| if i == 0 { f.pc } else { f.pc.saturating_sub(4) }).collect();
        let (lines, note) = self.source_lines(&probes);
        let mut jf = Vec::new();
        for (i, f) in frames.iter().enumerate() {
            let mut name = self.pc_name(n, probes[i]);
            name.offset = name.offset.map(|o| o + (f.pc - probes[i]));
            let loc = lines.get(i).cloned().flatten();
            let mut text = format!("#{i} {:#x}{}", f.pc, name.text());
            if let Some((file, l)) = &loc { text += &format!(" at {file}:{l}"); }
            line(out, format_args!("{text}"))?;
            let mut fields = vec![
                ("index", J::UInt(i as u64)),
                ("pc", hex(f.pc)),
                ("function", name.function.as_ref().map_or(J::Null, |n| J::Str(n.clone()))),
                ("offset", name.offset.map_or(J::Null, J::UInt)),
                ("file", loc.as_ref().map_or(J::Null, |(f, _)| J::Str(f.clone()))),
                ("line", loc.as_ref().map_or(J::Null, |(_, l)| J::UInt(u64::from(*l)))),
            ];
            if let Some(lib) = name.library { fields.push(("library", J::Str(lib))); }
            jf.push(J::Obj(fields));
        }
        let mut v = vec![("frames", J::Arr(jf))];
        if let Some(nt) = note {
            line(out, format_args!("{nt}"))?;
            v.push(("source_note", J::Str(nt)));
        }
        Ok(v)
    }

    /// M58 B5: move to (n, k) with phase `Bp` and print `where`'s line. A position the recording does not reach is
    /// an error naming the last one; the cursor stays where it was. M66 (D9): in a recording without an ending a
    /// position past its last record is not an error: the cursor stops at the last record, which says how it ends.
    fn cmd_goto<W: Write>(&mut self, n: usize, k: u64, out: &mut W) -> Result<(), String> {
        let at = (self.n, self.k, self.phase);
        if let Err(e) = self.reseek(n, k) {
            self.recover(at)?;
            let (last, ended) = self.last_position()?;
            if let (Some(ended), true) = (ended, (n, k) > last) {
                self.reseek(last.0, last.1)?;
                self.phase = Phase::Watch; // the end sits after every hit, as a terminal's park does
                line(out, format_args!("the recording ends here: {}", ended.how()))?;
                return self.cmd_where(out);
            }
            return Err(format!("goto ({n}, {k}): {e}; the recording's last position is ({}, {})", last.0, last.1));
        }
        self.cmd_where(out)
    }

    /// The recording's last position, the terminal's park, and how the recording ends when it has no ending. The
    /// cursor is restored.
    fn last_position(&mut self) -> Result<((usize, u64), Option<crate::ending::Ended>), String> {
        let at = (self.n, self.k, self.phase);
        let (bps, ws) = (std::mem::take(&mut self.breakpoints), std::mem::take(&mut self.watches));
        let r = self.cmd_continue(&mut std::io::sink());
        let pos = (self.n, self.k);
        let ended = match &r { Ok(Halt::Terminal(t)) => self.ended_of(&t.outcome), _ => None };
        self.breakpoints = bps;
        self.watches = ws;
        self.recover(at)?;
        match r? {
            Halt::Terminal(_) => Ok((pos, ended)),
            h => Err(format!("goto: no end of the recording was reached ({h:?})")),
        }
    }

    /// M58 B5: who wrote `len` bytes at `op` last, before the cursor. It arms a temporary unscoped watch (with the
    /// user's other watches and breakpoints off, so only this write can stop it), runs `reverse-continue`, and
    /// reads its `Halt`. Whatever happens the user's breakpoints and watches come back.
    /// The address and length `last-write` watches. An address or a symbol is taken as given, 8 bytes unless a length
    /// is. A name no symbol has is looked up as a global variable, whose size is the length unless one is given.
    fn last_write_target(&self, op: &Operand, len: Option<u64>) -> Result<(u64, u64), String> {
        if let Operand::Sym(name) = op {
            if self.sym_hits(name).is_empty() {
                let (addr, size) = self.variable(name)?;
                let len = match len {
                    Some(l) => l,
                    None if matches!(size, 1 | 2 | 4 | 8) => size,
                    None => return Err(format!("`{name}` is {size} bytes, and last-write watches 1, 2, 4 or 8: name one of \
                                                its fields, or give a length (`last-write {name} 8` watches its first 8)")),
                };
                return Ok((addr, len));
            }
        }
        Ok((self.addr_of(op)?, len.unwrap_or(8)))
    }

    /// The address and size of a global variable, or of a field or element of one (`app.insert`, `table[3]`,
    /// `ns::count`), read from the cursor's program's debug info: lldb evaluates `&(expr)` and `sizeof(expr)` on the
    /// binary without running it. The program runs at its own file addresses, so lldb's address is the recording's.
    fn variable(&self, expr: &str) -> Result<(u64, u64), String> {
        let expr = expr.strip_prefix('&').unwrap_or(expr);
        let plain = !expr.is_empty() && expr.chars().all(|c| c.is_ascii_alphanumeric() || "_.[]:".contains(c));
        if !plain {
            return Err(format!("no symbol \"{expr}\", and last-write looks up only a global variable or a field or \
                                element of one (`app.insert`, `table[3]`); for anything else give an address"));
        }
        let cannot = |why: String| format!("no symbol \"{expr}\", and it cannot be looked up as a variable: {why}");
        let image = self.epoch_image().map_err(|e| cannot(if e.is_empty() { "the program's path is not in the recording".into() }
                                                          else { e.trim_start_matches("retrace: ").to_string() }))?;
        let lldb = crate::lldbcmd::lldb_usable().map_err(cannot)?;
        let arch = std::fs::read(&image).ok().and_then(|b| crate::source::arch_of(&b)).unwrap_or("arm64");
        let mut cmd = std::process::Command::new(lldb);
        cmd.args(["-x", "-b", "-a", arch,
                  "-o", &format!("p/x (unsigned long long)&({expr})"),
                  "-o", &format!("p/u (unsigned long long)sizeof({expr})"), "--"]).arg(&image);
        let res = match crate::tool::run(&mut cmd, None, crate::tool::ATOS_SECS) {
            Ok(r) => r,
            Err(crate::tool::ToolError::TimedOut) => return Err(cannot(format!("lldb timed out after {} s", crate::tool::ATOS_SECS))),
            Err(e) => return Err(cannot(format!("lldb did not run: {e:?}"))),
        };
        let text = format!("{}{}", String::from_utf8_lossy(&res.stdout), String::from_utf8_lossy(&res.stderr));
        let vals: Vec<&str> = text.lines()
            .filter_map(|l| l.trim().strip_prefix("(unsigned long long) "))
            .map(|v| v.rsplit(" = ").next().unwrap_or(v).trim())
            .collect();
        if let [a, n, ..] = vals[..] {
            let addr = u64::from_str_radix(a.trim_start_matches("0x"), 16).map_err(|_| cannot(format!("lldb printed {a}")))?;
            let size = n.parse::<u64>().map_err(|_| cannot(format!("lldb printed {n}")))?;
            return Ok((addr, size));
        }
        let why = text.lines().find_map(|l| l.split_once("error: ").map(|(_, e)| e.trim().to_string()))
            .unwrap_or_else(|| "lldb printed no value".into());
        Err(cannot(why))
    }

    fn cmd_last_write<W: Write>(&mut self, op: &Operand, len: Option<u64>, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        let (addr, len) = self.last_write_target(op, len)?;
        check_watch_len(len)?;
        check_watch_align(addr, len)?;
        if self.watches.len() >= 4 {
            return Err("last-write needs a free watchpoint slot; 4 are armed (hardware limit: DBGWVR0-3)".into());
        }
        if self.watches.iter().any(|&(a, _, _)| a == addr) {
            return Err(format!("{addr:#x} is already watched; `unwatch {addr:#x}` before `last-write`"));
        }
        let at = (self.n, self.k, self.phase);
        let (bps, ws) = (std::mem::take(&mut self.breakpoints), std::mem::take(&mut self.watches));
        // Nothing comes before the start of the recording, so from there the search runs back from its end.
        let from_end = (self.n, self.k) == (1, 0);
        let rep = self.last_write_from(addr, len, at, from_end, out);
        self.breakpoints = bps;
        self.watches = ws;
        rep
    }

    fn last_write_from<W: Write>(&mut self, addr: u64, len: u64, at: (usize, u64, Phase), from_end: bool, out: &mut W)
        -> Result<Vec<(&'static str, J)>, String> {
        if from_end {
            line(out, format_args!("at the start of the recording: searching back from its end"))?;
            self.cmd_continue(&mut std::io::sink())?;
        }
        self.watches = vec![(addr, len, None)];
        let halt = self.cmd_reverse_continue(&mut std::io::sink());
        // The report steps the writer once, so it too runs with the user's breakpoints and watches still off.
        self.watches.clear();
        let none = matches!(halt, Ok(Halt::NoEarlierHit));
        let rep = self.last_write_report(halt, addr, len, at, out)?;
        // Nothing in the whole recording wrote it: the cursor goes back to the start, where it was.
        if from_end && none { self.recover(at)?; }
        Ok(rep)
    }

    fn last_write_report<W: Write>(&mut self, halt: Result<Halt, String>, addr: u64, len: u64, at: (usize, u64, Phase), out: &mut W)
        -> Result<Vec<(&'static str, J)>, String> {
        let mut f: Vec<(&'static str, J)> = Vec::new();
        let hex_of = |b: Option<Vec<u8>>| b.map_or(J::Null, |b| J::Str(b.iter().map(|x| format!("{x:02x}")).collect()));
        match halt? {
            Halt::NoEarlierHit => {
                line(out, format_args!("no earlier write to {addr:#x}: it holds what it held when the program started"))?;
                f.push(("found", J::Bool(false)));
                f.push(("reason", J::Str("start".into())));
            }
            Halt::Exec { .. } => {
                // The scan met an exec first: the image that held this address is gone, and no write is later.
                let n = self.n;
                self.recover(at)?;
                line(out, format_args!("{}", no_write_since_exec(addr, n)))?;
                f.push(("found", J::Bool(false)));
                f.push(("reason", J::Str("exec".into())));
            }
            Halt::Watch { .. } => {
                let (n, k) = (self.n, self.k);
                let (pc, thread) = (self.sess().pc(), self.sess().current_thread());
                let before = self.sess().read_mem(addr, len as usize);
                // One step of the writing thread retires the store; a window end leaves `value_after` null.
                let after = match self.cmd_stepi(1, &mut std::io::sink())? {
                    Halt::Stepped => self.sess().read_mem(addr, len as usize),
                    _ => None,
                };
                self.reseek(n, k)?;
                self.phase = Phase::Watch;
                let name = self.pc_name(n, pc);
                let (lines, _) = self.source_lines(&[pc]);
                let loc = lines.into_iter().next().flatten();
                let mut text = format!("last write to {addr:#x} ({len} bytes): store at {pc:#x}{}", name.text());
                if let Some((file, l)) = &loc { text += &format!(" at {file}:{l}"); }
                text += &format!(" on thread {thread}, ({n}, {k})");
                line(out, format_args!("{text}"))?;
                f.push(("found", J::Bool(true)));
                f.push(("kind", J::Str("store".into())));
                f.push(("value_before", hex_of(before)));
                f.push(("value_after", hex_of(after)));
                f.extend(self.cmd_bt(None, out)?);
            }
            Halt::WatchSys { thread, .. } => {
                let n = self.n;
                // The write belongs to the event that ended window n - 1: park before it to read its number.
                self.park_before_event(n)?;
                let num = self.sess().peek_syscall().map(|(num, _)| num)
                    .ok_or_else(|| format!("last-write: no syscall event ends window {}", n - 1))?;
                self.reseek(n, 0)?;
                self.phase = Phase::Sys;
                let name = retrace_arch::syscall_name(num).map_or_else(|| format!("syscall{num}"), str::to_string);
                let after = self.sess().read_mem(addr, len as usize);
                line(out, format_args!("last write to {addr:#x}: syscall {name} ({num}) on thread {thread}, ({n}, 0)"))?;
                f.push(("found", J::Bool(true)));
                f.push(("kind", J::Str("syscall".into())));
                f.push(("thread", J::UInt(u64::from(thread))));
                // pc, function, file and line are the writer's, as `thread` is: at (n, 0) the current thread is the
                // one that runs next, which a call that blocked or switched leaves another. Null when the writer's
                // context is not there. These replace the cursor's own fields; when the writer is another thread, a
                // note the cursor's pc had is replaced too (by the writer's, or null).
                let (fields, note) = self.pc_fields(self.sess().thread_ctx(thread as usize).map(|c| c.regs.pc));
                f.extend(fields);
                if note.is_some() || thread != self.sess().current_thread() {
                    f.push(("source_note", note.map_or(J::Null, J::Str)));
                }
                f.push(("syscall", J::Obj(vec![("number", J::UInt(num)), ("name", J::Str(name))])));
                f.push(("value_before", J::Null));
                f.push(("value_after", hex_of(after)));
                self.follow_received(n, addr, len, &mut f, out)?;
            }
            h => return Err(format!("last-write: unexpected stop {h:?}")),
        }
        Ok(f)
    }

    /// M65 D9: this recording's stream index, from one replay pass the first time the command asks and from the run's own record of it
    /// after that. The live session is released for the pass (one VM per process) and the cursor put back, whether or not the pass
    /// worked; a pass that failed is an error here and in every later ask, never a silent fallback, because it means replay went wrong.
    fn stream_index(&mut self) -> Result<Rc<crate::streams::StreamIndex>, String> {
        let held = self.run.borrow().has_index(&self.trace);
        if !held { self.release(); }
        let built = self.run.borrow_mut().index(&self.trace);
        if !held { self.resume()?; }
        built
    }

    /// M65 D9: a byte a read call wrote, at the cursor `(n, 0)` after that read, may have come through a stream the
    /// program itself wrote to. When the read is a read-family call on a stream end (the model at the read says so), the
    /// stream index names the send that wrote the byte, and `last-write` continues from the bytes in the sender's buffer
    /// before that send. `f` holds the syscall outcome and gains `received` (see `outside_json`) for an outside end, or becomes
    /// `kind: "received"` with `sent` and `sender_last_write`. An answer the index lacks (`Unknown`) leaves today's
    /// output; a failed index pass is an error, never a silent fallback, because it means replay went wrong. The
    /// cursor ends at the read `(n, 0)` as a plain syscall outcome leaves it, so `explain` and `relay` (which read
    /// positions from the JSON) and a repeated `last-write` agree with it.
    fn follow_received<W: Write>(&mut self, n: usize, addr: u64, len: u64, f: &mut Vec<(&'static str, J)>, out: &mut W)
        -> Result<(), String> {
        use crate::streams::Received;
        let Some((rnum, rargs)) = self.syscall_event(n - 1) else { return Ok(()) };
        let read_family = matches!(rnum, 3 | 396 | 120 | 411 | 29 | 403);
        // Ask the model at the read, never the index: a file or tty read builds nothing.
        if !read_family || !self.sess().is_stream_fd(rargs[0]) { return Ok(()); }
        let found = self.stream_index()?.sender_of(n as u64, addr, len);
        match found {
            Received::Unknown => Ok(()),
            Received::Outside { fd, conn, offset, room } => {
                // One release for the whole hop: finding the other program's recording may replay others to see what each sent, crossing
                // into it opens one, and a process holds one VM. This recording's session is back before anything is returned, an
                // error from the other recording included.
                self.release();
                let hopped = self.hop_outside(fd, conn.as_ref(), (offset, room, len), f, out);
                self.resume()?;
                hopped
            }
            Received::Sent(sent) => {
                let (sent_json, sender) = self.describe_send(&sent, len, out)?;
                f.iter_mut().for_each(|(k, v)| if *k == "kind" { *v = J::Str("received".into()); });
                f.push(("position", J::Arr(vec![J::UInt(n as u64), J::UInt(0)])));
                f.push(("sent", sent_json));
                if sender != J::Null { f.push(("sender_last_write", sender)); }
                // Back to the read, where a plain syscall outcome leaves the cursor and where the JSON's `position` says
                // it is, so that another `last-write` on the address finds the write before the read.
                self.reseek(n, 0)?;
                self.phase = Phase::Sys;
                Ok(())
            }
        }
    }

    /// M66, M67: a byte read from another program, called with this recording's session released (a process holds one VM, and finding the other
    /// recording may replay others). Looks for the recording of this run that holds the other end of `conn` and sent the byte, says where the byte
    /// came from, and, when exactly one recording is the answer and this is not already the sender-side half of another answer, opens it and
    /// describes the send there. `at` is `(offset, room, len)`: the byte's offset in what the other program sent, how many bytes of the read's
    /// buffer lie from the asked byte to the end of the run the read wrote, and how many bytes were asked about. A pipe a child holds names no
    /// connection, so it has no recording to look for.
    fn hop_outside<W: Write>(&mut self, fd: u64, conn: Option<&retrace_trace::ConnAddrs>, at: (u64, u64, u64), f: &mut Vec<(&'static str, J)>, out: &mut W)
        -> Result<(), String> {
        use crate::peers::PeerLookup;
        let (offset, room, len) = at;
        let lookup = match conn {
            Some(c) => Some(crate::peers::find_peer(&self.run, &self.trace, c, offset, true)?),
            None => None,
        };
        let r = outside_json(fd, conn, offset, lookup.as_ref());
        line(out, format_args!("{}", outside_line(&r)))?;
        f.push(("received", r));
        let (Some(PeerLookup::Found(peer)), Some(conn), false) = (&lookup, conn, self.nested) else { return Ok(()) };
        // The index of the recording is held: the search just asked it what it sent.
        let index = self.run.borrow_mut().index(peer)?;
        // The send is the one whose bytes cover the offset on a connection that mirrors this one. A read that did not itself hold all the bytes
        // asked about (the buffer ends first) makes them more than one run, as a send's own edge does.
        let Some(sent) = index.outside_send(offset, len, |theirs| crate::peers::mirrors(conn, theirs)) else { return Ok(()) };
        let sent = sent.within_read(len, room);
        let mut there = self.beside(peer)?;
        let (sent_json, sender) = there.describe_send(&sent, len, out)?;
        f.push(("sent", sent_json));
        f.push(("sender_last_write", sender));
        Ok(())
    }

    /// M65 D9, M67: the send `sent` of this recording (`len` bytes asked about, from its first): the call, its thread and position, and the
    /// line of the program that made it, as one line of text; then the last write before the send to the bytes it sent, from the same search
    /// `last-write` makes. Returns the `sent` object and the `sender_last_write` object, `Null` for the second when this is itself the
    /// sender-side half of another answer, which nests no deeper. A recording opened beside the user's names itself in the line and in both objects.
    /// The cursor is left wherever the search ended: the caller puts it back.
    fn describe_send<W: Write>(&mut self, sent: &crate::streams::Sent, len: u64, out: &mut W) -> Result<(J, J), String> {
        let nw = sent.landmark as usize;
        let (snum, _) = self.syscall_event(nw - 1).ok_or_else(|| format!("last-write: landmark {nw} is not the send the stream index names"))?;
        let sname = retrace_arch::syscall_name(snum).map_or_else(|| format!("syscall{snum}"), str::to_string);
        // The sender at its send: parked before the call, where its frames show the line that sent.
        self.park_before_event(nw)?;
        let tid = sent.thread as u32;
        let frames = self.cmd_bt(Some(tid), &mut std::io::sink())?.into_iter().find(|(k, _)| *k == "frames")
            .map_or(J::Null, |(_, v)| v);
        let at = match &frames {
            // The send's own line: the first frame of the program's code that has one, else any frame that has.
            J::Arr(fs) => {
                let lined = |fr: &&J| get_of(fr, "line").is_some_and(|l| *l != J::Null);
                fs.iter().find(|fr| lined(fr) && crate::explain::is_own_frame(fr)).or_else(|| fs.iter().find(lined)).or(fs.first()).cloned()
            }
            _ => None,
        };
        let field = |k: &str| at.as_ref().and_then(|a| get_of(a, k)).cloned().unwrap_or(J::Null);
        let mut text = format!("received from {sname} ({snum}) on thread {}, ({nw}, 0): sent from {:#x}", sent.thread, sent.source);
        if let (Some(J::Str(file)), Some(J::UInt(l))) = (at.as_ref().and_then(|a| get_of(a, "file")), at.as_ref().and_then(|a| get_of(a, "line"))) {
            text += &format!(" at {file}:{l}");
        }
        if self.beside { text += &format!(", in {}", self.trace.display()); }
        line(out, format_args!("{text}"))?;
        // Asked bytes that are not one run of one send: the first byte is the one followed.
        let mut follow = len;
        if !sent.whole {
            line(out, format_args!("(the {len} bytes came from more than one send; following the first byte)"))?;
            follow = 1;
        }
        if check_watch_len(follow).is_err() || check_watch_align(sent.source, follow).is_err() { follow = 1; }
        let mut sent_json = vec![
            ("syscall", J::Obj(vec![("number", J::UInt(snum)), ("name", J::Str(sname))])),
            ("thread", J::UInt(u64::from(tid))),
            ("position", J::Arr(vec![J::UInt(nw as u64), J::UInt(0)])),
            ("function", field("function")), ("file", field("file")), ("line", field("line")),
            ("source_address", hex(sent.source)),
        ];
        if !sent.whole { sent_json.push(("whole", J::Bool(false))); }
        // The search from before the send, for the bytes where the sender had them. One level: a relay's
        // own sender is the next `explain` hop's to find.
        let was = std::mem::replace(&mut self.nested, true);
        let inner = if was { Ok(Vec::new()) } else { self.cmd_last_write(&Operand::Addr(sent.source), Some(follow), out) };
        self.nested = was;
        let inner = inner?;
        let mut sender = if was { J::Null } else { J::Obj(overlay(self.state_fields(), inner)) };
        if self.beside {
            let recording = || J::Str(self.trace.to_string_lossy().into_owned());
            sent_json.push(("recording", recording()));
            if let J::Obj(v) = &mut sender { v.push(("recording", recording())); }
        }
        Ok((J::Obj(sent_json), sender))
    }

    fn cmd_where<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        let pc = self.sess().pc();
        let a = self.annot(self.n, pc);
        line(out, format_args!("at ({}, {}) pc={pc:#x} thread={}{a}",
            self.n, self.k, self.sess().current_thread()))
    }

    fn cmd_examine<W: Write>(&mut self, addr: u64, len: usize, out: &mut W) -> Result<(), String> {
        match self.sess().read_mem(addr, len) {
            Some(bytes) => {
                let hex = bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
                line(out, format_args!("{addr:#x}: {hex}"))
            }
            None => line(out, format_args!("unmapped")),
        }
    }

    /// Step forward `count` instructions in place. On the window boundary the primitive errs
    /// (naming the window length) and spends the session — print the length clause and re-seek to
    /// the unchanged pre-command coordinate. NOTE: `M` in the error line is the number of
    /// instructions REMAINING from the current step K to the window end (i.e. window_len − K), which
    /// equals the full window length only when stepped from K = 0.
    pub(crate) fn cmd_stepi<W: Write>(&mut self, count: u64, out: &mut W) -> Result<Halt, String> {
        if count > 0 { if let Some(h) = self.step_at_pending_terminal(out)? { return Ok(h); } }
        let res = self.sess_mut().step_insns(count);
        match res {
            // An arrival (R4) only if it moved: `stepi 0` stands still, so the cursor stays (§3b).
            Ok(()) => { self.k += count; if count > 0 { self.phase = Phase::Bp; } Ok(Halt::Stepped) }
            Err(msg) => {
                // M54 §3i (T6-d): standing on the svc of an exec, the step is the exec: it crosses the
                // landmark and stops there, as `continue` does.
                if count > 0 && self.exec_ahead(self.n) {
                    let (n0, k0, p0) = (self.n, self.k, self.phase);
                    if self.probe_window_len(n0)? == k0 {
                        self.reseek(n0, k0)?;
                        let adv = self.sess_mut().advance_or_end().map_err(|d|
                            format!("stepi diverged at landmark {} pc {:#x}: {}", d.landmark, d.pc, d.detail))?;
                        match adv {
                            Advance::Exited(report) => return self.park_at_terminal(report, out),
                            Advance::Event => {
                                let n = self.sess().landmark();
                                if let Some(h) = self.exec_stop(n, out)? { return Ok(h); }
                                return Err("stepi: the exec trap's landmark is not an exec stop".into());
                            }
                            _ => return Err("stepi: a hardware stop during a one-event crossing".into()),
                        }
                    }
                    self.reseek(n0, k0)?;
                    self.phase = p0;
                }
                let head = msg.split("; cannot step").next().unwrap_or(&msg);
                line(out, format_args!("error: {head}"))?;
                // The position did not change, so neither does the cursor.
                let (n0, k0, p0) = (self.n, self.k, self.phase);
                self.reseek(n0, k0)?;
                self.phase = p0;
                Ok(Halt::Refused(head.to_string()))
            }
        }
    }

    /// Fix round 2 of final fix 2 (N1): at a position where a C5 terminal is pending (an exec that released a fatal
    /// signal, parked at its exec stop `(n, 0)`), the process is already dead natively, so a forward step runs
    /// nothing: it reports the terminal as `continue` does and the cursor stays at `(n, 0)`. `None` anywhere else.
    fn step_at_pending_terminal<W: Write>(&mut self, out: &mut W) -> Result<Option<Halt>, String> {
        if self.sess().terminal_pending().is_none() { return Ok(None); }
        match self.sess_mut().advance_or_end().map_err(|d| format!("step diverged at landmark {} pc {:#x}: {}", d.landmark, d.pc, d.detail))? {
            Advance::Exited(report) => self.park_at_terminal(report, out).map(Some),
            _ => Err("step: a pending terminal did not end the run".into()),
        }
    }

    /// Step backward `count` instructions by coordinate arithmetic, crossing a landmark boundary via
    /// one probe of the previous window's length, then one final seek to the resolved coordinate. At
    /// (1, 0) it cannot go earlier: print `at start of recording` and stop.
    pub(crate) fn cmd_reverse_stepi<W: Write>(&mut self, count: u64, out: &mut W) -> Result<Halt, String> {
        let (mut n, mut k) = (self.n, self.k);
        let mut at_start = false;
        for _ in 0..count {
            if k > 0 {
                k -= 1;
            } else if n > 1 {
                n -= 1;
                k = self.probe_window_len(n)?;
            } else {
                at_start = true; // (1, 0): the start of the recording
                break;
            }
        }
        if at_start {
            line(out, format_args!("at start of recording"))?;
        }
        // An arrival (R4) only if it moved. `reverse-stepi 0`, or one at (1, 0), stands still, so
        // the cursor keeps its phase (§3b).
        let (moved, p0) = ((n, k) != (self.n, self.k), self.phase);
        self.reseek(n, k)?;
        if !moved { self.phase = p0; }
        Ok(if at_start { Halt::AtStart } else { Halt::Stepped })
    }

    /// Report a terminal `Advance::Exited` and park the session on it. Both of `cmd_continue`'s
    /// `Exited` arms (the scan, and the finish's one-event crossing of a trap or a fault, R10) route
    /// here so the two stay identical.
    ///
    /// Every terminal (an `exit`, a crash, a fatal signal) parks at `(T, K_f)`: `T` is the terminal
    /// event's own window, which `landmark()` still names because `advance()` reports `Exited`
    /// without consuming a landmark, and `K_f` is that window's full length, the count of its
    /// instructions that DID retire. Stepping that far leaves the guest immediately before the one
    /// instruction that never retires, the exit `svc` or the faulting instruction, so `pc()` IS
    /// that instruction. The cursor's phase there is `Watch`, the last phase at a coordinate, so
    /// the terminal sits AFTER every hit in the recording, a breakpoint on that last instruction
    /// included: a following `reverse-continue` finds the last of them (which is what makes "run
    /// backward from the crash to the corrupting store" work), and `continue` just reports the end
    /// again. Until M41's final review (R18) an exit parked at `(E, 0)`, before its own window,
    /// so a hit in the exit window was lost backward and re-reported by every `continue` after
    /// the exit; and every terminal took phase `Bp`, so a breakpoint on the terminal instruction
    /// itself was lost backward.
    fn park_at_terminal<W: Write>(&mut self, report: ReplayReport, out: &mut W) -> Result<Halt, String> {
        match &report.outcome {
            Outcome::Exit { code } => line(out, format_args!("exited (code {code})"))?,
            Outcome::Crash { pc, esr, far, .. } => {
                let a = self.annot(self.sess().landmark(), *pc);
                line(out, format_args!("guest crashed: pc={pc:#x} far={far:#x} esr={esr:#x}{a}"))?
            }
            // M11: terminal like a crash, and it inherits the same seek machinery — but it is NOT
            // presented as one. Calling a SIGABRT a fault is the same lie that got Event::Crash
            // reuse rejected in the spec, and the debug output would carry it forever.
            Outcome::Signal { sig } => line(out, format_args!("guest terminated by signal {sig}"))?,
            // M66 (D9): a recording without an ending ends at its last record, parked as a terminal is, and says how.
            Outcome::Refused(_) | Outcome::Incomplete(_) => {
                let how = self.ended_of(&report.outcome).map(|e| e.how()).unwrap_or_default();
                line(out, format_args!("the recording ends here: {how}"))?
            }
        }
        let mut t = self.sess().landmark();
        // M66 (D9): a wall replay meets while it finishes the last landmark (the deadlock wall after a call that
        // blocked its last thread) fails that landmark's own seek, as it fails replay's: the last position a session
        // reaches is the window before it, parked at its trap.
        if matches!(report.outcome, Outcome::Refused(_)) {
            let events = self.cache.decoded(&self.trace)?.events().len();
            t = t.min(events.saturating_sub(1)).max(1);
        }
        let kf = self.probe_window_len(t)?; // drops the live session (one VM per process)
        self.reseek(t, kf)?;
        self.phase = Phase::Watch; // after every hit, the terminal instruction's breakpoint too
        Ok(Halt::Terminal(report))
    }

    /// Run forward to the first hit after the cursor (M41 §3c), or to the guest's end.
    ///
    /// **Finish** the current coordinate first:
    /// - a breakpoint that a syscall hit left ahead of the cursor at (n, 0) is reported;
    /// - if the cursor stands on a breakpoint or on a watched store, the instruction is executed,
    ///   with the watches armed unless the cursor is ON its store. So a store under a breakpoint
    ///   still reports (t0 M3), and one already reported is stepped over;
    /// - a trap or a fault there is crossed with `advance()`, with the watches armed for that one
    ///   event (R10).
    ///
    /// Then **scan** at native speed with hardware breakpoints (one DBGBVR slot each; ≤ 6) and
    /// watchpoints armed. A mid-window hit resolves to an exact (N, K) from `kctx`, and the landmark
    /// check catches a breakpoint exactly on a boundary. With nothing armed, runs to the end.
    pub(crate) fn cmd_continue<W: Write>(&mut self, out: &mut W) -> Result<Halt, String> { self.continue_until(None, out) }

    /// `cmd_continue`'s run, with one extra stop (M43 §3d): with `until: Some(t)`, arriving at a
    /// boundary where thread `t` is current ends the run as `Halt::Stepped`, before anything at that
    /// coordinate. `step_thread` uses it when the stepped thread blocked, and when it is not running
    /// (M44 B6(b)). With `None` it is `continue` exactly.
    ///
    /// With `Some(t)` the user's hits are armed as for `continue` (M44 B6(a)), and a hit by another
    /// thread during one such step ends it: `run_until_thread` reports it on `t`. M43 armed
    /// nothing here (spec R7's fallback), because lldb-2100 re-stepped its thread forever when the
    /// hit was answered on the other thread (Task 4's measurement: 307,016 × `vCont;s:1` in 60 s).
    pub(crate) fn continue_until<W: Write>(&mut self, until: Option<u32>, out: &mut W) -> Result<Halt, String> {
        // M44 B6(a): an until-run arms the user's hits too; `run_until_thread` turns a hit into
        // `StepInterrupted`. (M43's R7 fallback armed nothing, because the hit was reported on the
        // other thread and lldb looped on that; t0 L7's form names the stepped thread instead.)
        let (bps, ws): (Vec<u64>, Vec<(u64, u64)>) =
            (self.breakpoints.clone(), self.watches.iter().map(|&(a, l, _)| (a, l)).collect());
        let diverged = |d: retrace_core::Divergence|
            format!("continue diverged at landmark {} pc {:#x}: {}", d.landmark, d.pc, d.detail);
        'finish: loop {
            // ---- Finish (n, k): its hits still ahead of the cursor ----
            loop {
                // M43 §3d's arrival invariant: end when `t` is current, before anything at that
                // coordinate (M41 R4). Load-bearing since M44 B6(b): a step of a thread that is not
                // running enters the finish wherever the cursor stands. If the running thread stands
                // on a user breakpoint at a blocking trap (lldb lifts a breakpoint only for a thread
                // it resumes), the finish crosses that trap to (n + 1, 0, Sys), where `t` may arrive.
                // This check ends the run there; the scan would start past the arrival and run `t`'s
                // window (`gdbserver_e2e`'s `…past_the_running_threads_breakpointed_trap` row). A
                // blocked step enters at (n, 0, Sys) with another thread current, and crosses to an
                // arrival here only after a scoped-out watch (`continue 'finish` below), which the
                // gdbserver cannot set.
                if let Some(t) = until {
                    if self.k == 0 && self.phase == Phase::Sys && self.sess().current_thread() == t {
                        self.phase = Phase::Bp;
                        return Ok(Halt::Stepped);
                    }
                }
                let pc = self.sess().pc();
                let on_bp = bps.contains(&pc);
                if self.phase == Phase::Sys && on_bp {
                    // A breakpoint behind a syscall hit at (n, 0) is still ahead (t0 M5).
                    let a = self.annot(self.n, pc);
                    line(out, format_args!("hit {pc:#x} at ({}, 0){a}", self.n))?;
                    self.phase = Phase::Bp;
                    return Ok(Halt::Break);
                }
                if !on_bp && self.phase != Phase::Watch {
                    break; // nothing here is behind the cursor: the scan reports whatever is next
                }
                // Execute the instruction at (n, k). Its store is still ahead of the cursor unless
                // the cursor is ON it, so arm the watches exactly then.
                let arm = self.phase != Phase::Watch;
                if arm { self.sess_mut().arm_watchpoints(&ws); }
                let stepped = self.sess_mut().step_armed();
                if arm { self.sess_mut().clear_watchpoints(); } // the kept-session invariant
                match stepped? {
                    Armed::Retired => { self.k += 1; break; } // (n, k + 1): nothing there examined yet
                    Armed::Watch => {
                        let (n, k) = (self.n, self.k);
                        let watched = watched_of(&ws, self.sess().far());
                        let thread = self.sess().current_thread();
                        self.phase = Phase::Watch; // parked pre-retire on the store
                        if self.watch_thread_matches(watched, thread) {
                            let a = self.annot(n, pc);
                            line(out, format_args!("hit watch {watched:#x} (write at {pc:#x}) at ({n}, {k}){a}"))?;
                            return Ok(Halt::Watch { watched });
                        }
                        // Scoped out (M15 Task 8): passed, not reported. The next turn steps over it.
                    }
                    Armed::AtTrap | Armed::Fault => {
                        // The instruction ends the window (a trap) or faults (R10): nothing retired.
                        // `advance()` consumes the trap, or delivers or ends the fault, from a fresh
                        // session parked before it — the pre-M41 crossing's own move — with the
                        // watches armed for that one event, so a syscall write to a watched range is
                        // reported (M5 final-review M-1), and breakpoints off, so the parked
                        // position is not re-reported. No instruction retires during it.
                        let (n, k) = (self.n, self.k);
                        self.reseek(n, k)?;
                        self.sess_mut().arm_watchpoints(&ws);
                        let adv = self.sess_mut().advance_or_end().map_err(diverged)?;
                        match adv {
                            Advance::Exited(report) => return self.park_at_terminal(report, out),
                            Advance::WatchSyscall { watched, thread } if self.watch_thread_matches(watched, thread) => {
                                self.sess_mut().clear_watchpoints();
                                let n = self.sess().landmark();
                                line(out, format_args!("hit watch {watched:#x} (syscall write) at ({n}, 0)"))?;
                                (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                                return Ok(Halt::WatchSys { watched, thread });
                            }
                            Advance::Event | Advance::WatchSyscall { .. } => {
                                // A plain event, or a syscall write scoped out by thread: at
                                // (n + 1, 0) only the Sys phase is behind the cursor.
                                self.sess_mut().clear_watchpoints();
                                let n = self.sess().landmark();
                                (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                                // M54 §3i: the trap crossed was an exec, so the stop is at its landmark.
                                if let Some(h) = self.exec_stop(n, out)? { return Ok(h); }
                            }
                            Advance::Break | Advance::Watch { .. } => return Err(
                                "continue: a hardware stop during a one-event crossing (breakpoints are off \
                                 and the guest is parked on the trap or fault)".into()),
                        }
                    }
                    Armed::Break => return Err(
                        "continue: a breakpoint stop with no breakpoint armed (the kept-session invariant)".into()),
                }
            }
            // ---- Scan from (n, k): the finish left nothing here behind the cursor ----
            let (start_n, start_k) = (self.n, self.k);
            self.sess_mut().arm_breakpoints(&bps);
            self.sess_mut().arm_watchpoints(&ws);
            loop {
                match self.sess_mut().advance_or_end().map_err(diverged)? {
                    Advance::Break => {
                        let n = self.sess().landmark();
                        let p_hit = self.sess().pc();
                        let a = self.annot(n, p_hit);
                        line(out, format_args!("hit {p_hit:#x} at ({n}, +?){a}"))?;
                        // M40's R11, fixed: resolve FROM kctx, not kctx + 1. In the start window
                        // kctx is the scan's start, where a breakpoint is still ahead (the finish
                        // stepped off any it had passed); in a later window kctx is 0, and a hit at
                        // (n, 0) is found rather than skipped.
                        let kctx = if n == start_n { start_k } else { 0 };
                        self.session = None; // free the VM before the resolution seek
                        let k = resolve_nth(&self.trace, &mut self.cache, n, kctx, HitKind::Break(&[p_hit]), 1, p_hit)?;
                        line(out, format_args!("resolved ({n}, {k})"))?;
                        self.reseek(n, k)?; // phase Bp
                        return Ok(Halt::Break);
                    }
                    Advance::Event => {
                        // M54 §3i (C6): an exec landmark ends the run, before anything at its position.
                        let n = self.sess().landmark();
                        if let Some(h) = self.exec_stop(n, out)? { return Ok(h); }
                        if let Some(t) = until {
                            if self.sess().current_thread() == t {
                                let n = self.sess().landmark();
                                self.sess_mut().clear_breakpoints(); // keep this session, hit-clean
                                self.sess_mut().clear_watchpoints();
                                (self.n, self.k, self.phase) = (n, 0, Phase::Bp);
                                return Ok(Halt::Stepped);
                            }
                        }
                        let pc = self.sess().pc(); // the INCOMING thread's after a block (§3a)
                        if bps.contains(&pc) {
                            let n = self.sess().landmark();
                            let a = self.annot(n, pc);
                            line(out, format_args!("hit {pc:#x} at ({n}, 0){a}"))?;
                            self.sess_mut().clear_breakpoints(); // keep this session, hit-clean
                            self.sess_mut().clear_watchpoints();
                            (self.n, self.k, self.phase) = (n, 0, Phase::Bp);
                            return Ok(Halt::Break);
                        }
                        // no boundary match; keep scanning (hardware breakpoints stay armed)
                    }
                    Advance::Exited(report) => return self.park_at_terminal(report, out),
                    // Both watch arms name their `thread` field (not `..`): M15 Task 5 plumbs the
                    // writing thread through `Advance`, and naming it keeps every site that drops
                    // it greppable.
                    Advance::Watch { thread } => {
                        let n = self.sess().landmark();
                        let p_hit = self.sess().pc();
                        let watched = watched_of(&ws, self.sess().far());
                        let matched = self.watch_thread_matches(watched, thread);
                        if matched {
                            let a = self.annot(n, p_hit);
                            line(out, format_args!("hit watch {watched:#x} (write at {p_hit:#x}) at ({n}, +?){a}"))?;
                        }
                        // The FIRST watch stop from kctx is this hit, found by the hardware BY
                        // ADDRESS (M40). This resolution runs whether or not the hit is scoped out:
                        // the vCPU is physically parked pre-retire at the store either way.
                        let kctx = if n == start_n { start_k } else { 0 };
                        self.session = None; // free the VM before the resolution seek
                        let k = resolve_nth(&self.trace, &mut self.cache, n, kctx, HitKind::Watch(&ws), 1, p_hit)?;
                        if matched {
                            line(out, format_args!("resolved ({n}, {k})"))?;
                        }
                        self.reseek(n, k)?;
                        self.phase = Phase::Watch;
                        if matched {
                            return Ok(Halt::Watch { watched });
                        }
                        // Scoped out (M15 Task 8): the finish steps over it. R8: a loop where M15
                        // recursed into this function, which could overflow the stack on a hot
                        // scoped-out write loop.
                        continue 'finish;
                    }
                    Advance::WatchSyscall { watched, thread } => {
                        if self.watch_thread_matches(watched, thread) {
                            // Reported even when this event is also `t`'s arrival: the write sits at
                            // (n, 0, Sys), which orders before the arrival's (n, 0, Bp).
                            let n = self.sess().landmark();
                            line(out, format_args!("hit watch {watched:#x} (syscall write) at ({n}, 0)"))?;
                            self.sess_mut().clear_breakpoints(); // keep this session, hit-clean
                            self.sess_mut().clear_watchpoints();
                            (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                            return Ok(Halt::WatchSys { watched, thread });
                        }
                        // Scoped out: the writing event is already consumed, so keep scanning. That
                        // skips the `Event` arm's arrival check, so an until-run would scan on past
                        // `t`'s resume point if this event were it. Unreachable today: only a
                        // thread-scoped watch is scoped out, and the gdbserver cannot scope one.
                        assert!(until.is_none(),
                            "an until-run met a thread-scoped watch: scanning on past its scoped-out syscall \
                             write would overshoot the stepped thread's resume point");
                    }
                }
            }
        }
    }

    /// M43 §3d: one instruction of thread `t` (retrace's id), as lldb's `s` needs it. A `t` that is
    /// live but not running is first run to until it is scheduled (M44 B6(b)). It crosses a
    /// trap, and a blocking syscall until `t` runs again, unless another thread's hit ends it first
    /// (`StepInterrupted`, M44 B6(a)), or the recording ends first on another thread (`Refused`,
    /// Ruling T12-a). A trap that is `t`'s own exit stops at the exit's boundary as `ThreadExited`
    /// (M44 B3), because nothing runs `t` again. A trap that returns to itself is
    /// never `Stepped`, because lldb re-steps a `trace` whose pc did not move forever (t0 L4b, L7).
    /// An instruction that branches to itself (`b .`) does retire with its pc unchanged and is
    /// `Stepped`: that is one real instruction, and lldb loops on it on a live target too.
    pub(crate) fn step_thread<W: Write>(&mut self, t: u32, out: &mut W) -> Result<Halt, String> {
        if let Some(h) = self.step_at_pending_terminal(out)? { return Ok(h); }
        let cur = self.sess().current_thread();
        if t != cur {
            // M44 B6(b): a live thread that is not running is run to until it is — the blocked
            // step's tail — then stepped one instruction. One that has exited, or never existed,
            // is still refused in place (§3d rule 1).
            let live = self.sess().thread_summaries().iter()
                .any(|s| s.tid == t && !matches!(s.state, ThreadState::Exited(_)));
            if !live {
                return Ok(Halt::Refused(format!("cannot step thread {}: it is not a live thread", t + 1)));
            }
            return match self.run_until_thread(t, false, out)? {
                Halt::Stepped => self.step_thread(t, out),
                other => Ok(other),
            };
        }
        let ws: Vec<(u64, u64)> = self.watches.iter().map(|&(a, l, _)| (a, l)).collect();
        let pc0 = self.sess().pc();
        self.sess_mut().arm_watchpoints(&ws);
        let stepped = self.sess_mut().step_armed();
        self.sess_mut().clear_watchpoints(); // the kept-session invariant
        match stepped? {
            Armed::Retired => { self.k += 1; self.phase = Phase::Bp; Ok(Halt::Stepped) }
            Armed::Watch => {
                let watched = watched_of(&ws, self.sess().far());
                self.sess_mut().step_insns(1)?; // retire it with nothing armed
                self.k += 1;
                self.phase = Phase::Bp;
                Ok(Halt::WatchStepped { watched })
            }
            Armed::AtTrap | Armed::Fault => {
                // cmd_continue's own crossing (R10): a fresh session parked before the trap, the
                // watches armed for this one event.
                let (n, k) = (self.n, self.k);
                self.reseek(n, k)?;
                self.sess_mut().arm_watchpoints(&ws);
                let adv = self.sess_mut().advance_or_end()
                    .map_err(|d| format!("step diverged at landmark {} pc {:#x}: {}", d.landmark, d.pc, d.detail));
                self.sess_mut().clear_watchpoints();
                match adv? {
                    Advance::Exited(report) => self.park_at_terminal(report, out),
                    Advance::WatchSyscall { watched, thread } => {
                        let n = self.sess().landmark();
                        (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                        Ok(Halt::WatchSys { watched, thread })
                    }
                    Advance::Event => {
                        let n = self.sess().landmark();
                        // M54 §3i (T6-d): a step across the exec svc is the exec stop.
                        if let Some(h) = self.exec_stop(n, out)? { return Ok(h); }
                        if self.sess().current_thread() == t {
                            (self.n, self.k, self.phase) = (n, 0, Phase::Bp);
                            if self.sess().pc() == pc0 {
                                // The cursor HAS crossed the event, to (n, 0). Only the pc stayed.
                                return Ok(Halt::Refused(format!(
                                    "the step crossed a trap that returns to itself: the replay moved \
                                     on to landmark {n}, but thread {}'s pc {pc0:#x} did not move", t + 1)));
                            }
                            return Ok(Halt::Stepped);
                        }
                        // M44 B3: or `t` exited, crossing its own exit. Nothing will run it again, so
                        // the until-run below would reach the end of the recording; stop here. Phase
                        // Sys, as the blocked arm below parks (M44 final review, Ruling FW-b): this is
                        // the crossing's own position, not an arrival of the thread now running, so a
                        // breakpoint at that thread's pc is still ahead and the next `c` reports it.
                        let exited = self.sess().thread_summaries().iter()
                            .any(|s| s.tid == t && matches!(s.state, ThreadState::Exited(_)));
                        if exited {
                            (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                            return Ok(Halt::ThreadExited { thread: t });
                        }
                        // `t` blocked. Run until it is current again, until another thread's hit
                        // (M44 B6(a)), or until the recording's end (Ruling T12-a, a refusal on
                        // `t`). Phase Sys: the crossing's own position, as `continue`'s
                        // finish leaves it, so a breakpoint at the incoming thread's pc is ahead.
                        (self.n, self.k, self.phase) = (n, 0, Phase::Sys);
                        self.run_until_thread(t, true, out)
                    }
                    Advance::Break | Advance::Watch { .. } => Err(
                        "step: a hardware stop during a one-event crossing (breakpoints are off and the \
                         guest is parked on the trap or fault)".into()),
                }
            }
            Armed::Break => Err("step: a breakpoint stop with no breakpoint armed".into()),
        }
    }

    /// Run until thread `t` is current (M43 §3d's until-run), with the user's hits armed: `again`
    /// after `t` blocked in its own step, or for the first time from the cursor in a step of a `t`
    /// that is not running (M44 B6(b)). A hit on the way ends the run as `StepInterrupted` on `t`
    /// (M44 B6(a)), parked where `continue` parks that hit; the server re-parks it as it does
    /// `continue`'s (Ruling T11-a).
    ///
    /// The recording's end on another thread, before `t` runs, is `t`'s refusal, naming that
    /// terminal, with the cursor parked at it (Ruling T12-a). Answered as the other thread's
    /// terminal, the stop named a thread lldb-2100 had suspended for the step, so lldb ignored it
    /// and re-stepped `t` without end (the review's probe on crashthread: 128 × `vCont;s:1` in
    /// 30 s). Each re-step reached the same terminal again.
    fn run_until_thread<W: Write>(&mut self, t: u32, again: bool, out: &mut W) -> Result<Halt, String> {
        // A breakpoint's or a store's thread is the current one. A syscall write's is the thread
        // that issued it, which is the `thread` that `Advance::WatchSyscall` carries, not whichever
        // thread is current after it. That is right whether or not the syscall blocked: one that
        // blocked has already switched away from its thread, and one that did not has not. A
        // terminal's is the current one, as the server reports it.
        Ok(match self.continue_until(Some(t), out)? {
            Halt::Break => {
                let by = self.sess().current_thread();
                Halt::StepInterrupted { thread: t, by, hit: Hit::Break }
            }
            Halt::Watch { watched } => {
                let by = self.sess().current_thread();
                Halt::StepInterrupted { thread: t, by, hit: Hit::Watch { watched } }
            }
            Halt::WatchSys { watched, thread: by } => Halt::StepInterrupted { thread: t, by, hit: Hit::WatchSys { watched } },
            Halt::Terminal(r) if self.sess().current_thread() != t => {
                let by = self.sess().current_thread() + 1;
                let what = match r.outcome {
                    Outcome::Exit { code } => format!("the guest exited (code {code}) on thread {by}"),
                    Outcome::Crash { pc, esr, far, .. } => format!("thread {by} crashed: pc={pc:#x} far={far:#x} esr={esr:#x}"),
                    Outcome::Signal { sig } => format!("the guest was terminated by signal {sig} on thread {by}"),
                    // M66 (D9): the end of a recording without an ending, on the thread that was running.
                    Outcome::Refused(_) | Outcome::Incomplete(_) => format!("its last record is on thread {by}"),
                };
                Halt::Refused(format!("the recording ended ({what}) before thread {} ran{}",
                    t + 1, if again { " again" } else { "" }))
            }
            other => other,
        })
    }

    /// Run backward to the last hit — breakpoint, hardware watch, or syscall watch — before the
    /// cursor P = (n, k, phase) in M41's hit order (spec §3b, §3d; M40 §3b for the one pass).
    /// Replay only runs forward, so this makes ONE
    /// forward pass from landmark 1 and remembers the last qualifying hit:
    /// - phase 1 runs every window before P's at native speed, stepping over each hit in place;
    /// - phase 2 single-steps P's own window up to P, so exactly the hits before P count.
    ///
    /// Then it resolves only that one hit (`resolve_nth`, by ordinal) and parks there: at most three
    /// seeks, however many hits the pass went through. The pre-M40 loop re-seeked and resolved at
    /// every hit it passed, by pc, so a store that ran on other addresses first cost a full
    /// iteration per run (t0 M2/M6: 183 runs in one window of rung 8, ~20.8 s CPU each).
    ///
    /// A scoped-out watch hit still occupies an ordinal, because the hardware fired for it. The
    /// thread FILTER applies only where `last` is decided (M15 Task 8; spec R4). A breakpoint on a
    /// watched store yields both hits, breakpoint first (R3): its step-off keeps the watches armed.
    pub(crate) fn cmd_reverse_continue<W: Write>(&mut self, out: &mut W) -> Result<Halt, String> {
        enum RHit { Exec, Bp { pc: u64, ord: u64 }, Watch { watched: u64, pc: u64, ord: u64 }, WatchSys { watched: u64, thread: u32 } }
        let (pn, pk, pphase) = (self.n, self.k, self.phase);
        let bps = self.breakpoints.clone();
        let ws: Vec<(u64, u64)> = self.watches.iter().map(|&(a, l, _)| (a, l)).collect();
        self.session = None; // the scan and the resolution use their own transient sessions
        let mut last: Option<(usize, RHit)> = None;
        {
            let mut s = checkpointed_seek(&self.trace, &mut self.cache, 1, 0)?;
            s.arm_breakpoints(&bps);
            s.arm_watchpoints(&ws);
            let mut win = s.landmark();
            let (mut bp_ord, mut w_ord) = (0u64, 0u64); // hits so far in window `win`
            let mut ended = false;
            let mut bps_off_for_crossing = false;
            // Phase 1: every window before P's, at native speed.
            while s.landmark() < pn {
                let adv = s.advance().map_err(|d| format!("reverse-continue diverged: {}", d.detail))?;
                if bps_off_for_crossing { s.arm_breakpoints(&bps); bps_off_for_crossing = false; }
                let n = s.landmark();
                if n != win { win = n; bp_ord = 0; w_ord = 0; }
                match adv {
                    // M54 §3i (C6): an exec landmark before P is a stop, at its arrival (n, 0, Bp).
                    Advance::Event => {
                        if self.exec_at(n).is_some() && (n, 0u64, Phase::Bp) < (pn, pk, pphase) {
                            last = Some((n, RHit::Exec));
                        }
                    }
                    // Exited covers BOTH terminals (exit and crash): either way the scan is over.
                    Advance::Exited(_) => { ended = true; break; }
                    Advance::Break => {
                        let pc = s.pc();
                        bp_ord += 1;
                        last = Some((n, RHit::Bp { pc, ord: bp_ord })); // breakpoints are never scoped
                        s.clear_breakpoints(); // step off it with the watches still armed (R3)
                        match s.step_watched()? {
                            Stepped::Retired => s.arm_breakpoints(&bps),
                            Stepped::Watch => {
                                w_ord += 1;
                                let (watched, thread) = (watched_of(&ws, s.far()), s.current_thread());
                                if self.watch_thread_matches(watched, thread) {
                                    last = Some((n, RHit::Watch { watched, pc, ord: w_ord }));
                                }
                                s.clear_watchpoints();
                                s.step_insns(1)?;
                                s.arm_watchpoints(&ws);
                                s.arm_breakpoints(&bps);
                            }
                            // The breakpoint is ON the window-ending trap, so nothing retires
                            // before it: step() left the guest parked at EL1 on the vector slot
                            // head (the trap itself, unconsumed), not re-seeked to EL0 on the svc
                            // the way `continue` is. The next advance() reaches that same
                            // Stop::Syscall, consumes it, and lands at (n+1, 0) — breakpoints stay
                            // off for exactly that one call (re-armed right after, above) so a
                            // breakpoint address coinciding with (n+1, 0) cannot re-fire against
                            // an instruction that never retires.
                            Stepped::AtTrap => bps_off_for_crossing = true,
                        }
                    }
                    Advance::Watch { thread } => {
                        w_ord += 1;
                        let (watched, pc) = (watched_of(&ws, s.far()), s.pc());
                        if self.watch_thread_matches(watched, thread) {
                            last = Some((n, RHit::Watch { watched, pc, ord: w_ord }));
                        }
                        // Step over the watched store in place: retire it with nothing armed, re-arm.
                        s.clear_breakpoints();
                        s.clear_watchpoints();
                        s.step_insns(1)?;
                        s.arm_breakpoints(&bps);
                        s.arm_watchpoints(&ws);
                    }
                    Advance::WatchSyscall { watched, thread } => {
                        // M41 §3d: a syscall write sits at (n, 0, Sys). It is before P unless P is
                        // that very hit (the cursor at (pn, 0, Sys)) — M40's stuck-loop guard (its
                        // Ruling 2) is that one case of this comparison. An ARRIVAL at (n, 0) has
                        // phase Bp, so the write just behind it counts (t0 M6, M7; spec R5).
                        if (n, 0u64, Phase::Sys) < (pn, pk, pphase) && self.watch_thread_matches(watched, thread) {
                            last = Some((n, RHit::WatchSys { watched, thread }));
                        }
                    }
                }
            }
            // Phase 2: P's own window, instruction by instruction, so exactly the hits before P count.
            if !ended {
                if s.landmark() != pn {
                    return Err(format!("reverse-continue: the scan overshot landmark {pn} (at {})", s.landmark()));
                }
                if win != pn { bp_ord = 0; w_ord = 0; }
                s.clear_breakpoints(); // compared by pc below
                let mut k = 0u64;
                while k < pk {
                    // Read BEFORE the step: the breakpoint check compares the pc about to execute.
                    // At (pn, 0) after a blocking event that is the INCOMING thread's (M41 §3a).
                    let pc = s.pc();
                    if bps.contains(&pc) {
                        bp_ord += 1;
                        last = Some((pn, RHit::Bp { pc, ord: bp_ord }));
                    }
                    match s.step_watched()? {
                        Stepped::Retired => k += 1,
                        Stepped::Watch => {
                            w_ord += 1;
                            // The store's pc is read AFTER the step: the guest is parked pre-retire
                            // on it. Since M41 §3a no thread switch is pending at a position the
                            // debugger observes, so this equals the pc read before the step; it is
                            // read after anyway, where the stop is (M40 final review).
                            let (watched, thread, pc) = (watched_of(&ws, s.far()), s.current_thread(), s.pc());
                            if self.watch_thread_matches(watched, thread) {
                                last = Some((pn, RHit::Watch { watched, pc, ord: w_ord }));
                            }
                            s.clear_watchpoints();
                            s.step_insns(1)?;
                            s.arm_watchpoints(&ws);
                            k += 1;
                        }
                        Stepped::AtTrap => return Err(format!(
                            "reverse-continue: window {pn} ended after {k} instruction(s), before P's {pk}")),
                    }
                }
                // M41 §3d: at K = pk itself, a breakpoint comes before a cursor that is ON the
                // store's watch (t0 M4). The pc is read before any step, as the loop above does.
                if pphase == Phase::Watch {
                    let pc = s.pc();
                    if bps.contains(&pc) {
                        bp_ord += 1;
                        last = Some((pn, RHit::Bp { pc, ord: bp_ord }));
                    }
                }
            }
        } // the scan session drops here: one VM per process
        // Defence (M40 final review): the scan only records hits strictly before P, so a resolved
        // coordinate at or after P means scan and resolver disagree. Fail loud rather than reseek
        // FORWARD under a command whose whole contract is "backward".
        let before_p = |n: usize, k: u64, ph: Phase| -> Result<(), String> {
            if (n, k, ph) < (pn, pk, pphase) { Ok(()) } else {
                Err(format!("reverse-continue: resolved ({n}, {k}, {ph:?}) is not before P ({pn}, {pk}, {pphase:?})"))
            }
        };
        // M54 §3i: the exec stop's report, shared by the exec hit itself and by a breakpoint on the new
        // image's entry, which is the same position (an arrival at (n, 0): R4 reports the exec alone).
        let exec_hit = |me: &mut Self, n: usize, out: &mut W| -> Result<Halt, String> {
            before_p(n, 0, Phase::Bp)?;
            let path = me.exec_at(n).expect("an exec landmark").to_vec();
            line(out, format_args!("exec {} at ({n}, 0)", String::from_utf8_lossy(&path)))?;
            me.reseek(n, 0)?; // phase Bp
            Ok(Halt::Exec { path })
        };
        match last {
            Some((n, RHit::Exec)) => exec_hit(self, n, out),
            Some((n, RHit::Bp { pc, ord })) => {
                let k = resolve_nth(&self.trace, &mut self.cache, n, 0, HitKind::Break(&bps), ord, pc)?;
                before_p(n, k, Phase::Bp)?;
                if k == 0 && self.exec_at(n).is_some() { return exec_hit(self, n, out); }
                let a = self.annot(n, pc);
                line(out, format_args!("hit {pc:#x} at ({n}, {k}){a}"))?;
                self.reseek(n, k)?; // phase Bp
                Ok(Halt::Break)
            }
            Some((n, RHit::Watch { watched, pc, ord })) => {
                let k = resolve_nth(&self.trace, &mut self.cache, n, 0, HitKind::Watch(&ws), ord, pc)?;
                before_p(n, k, Phase::Watch)?;
                let a = self.annot(n, pc);
                line(out, format_args!("hit watch {watched:#x} (write at {pc:#x}) at ({n}, {k}){a}"))?;
                self.reseek(n, k)?;
                self.phase = Phase::Watch;
                Ok(Halt::Watch { watched })
            }
            Some((n, RHit::WatchSys { watched, thread })) => {
                before_p(n, 0, Phase::Sys)?;
                line(out, format_args!("hit watch {watched:#x} (syscall write) at ({n}, 0)"))?;
                self.reseek(n, 0)?;
                self.phase = Phase::Sys;
                Ok(Halt::WatchSys { watched, thread })
            }
            None => {
                line(out, format_args!("no earlier hit"))?;
                // The cursor stays where it was (Review Focus 5).
                self.reseek(pn, pk)?;
                self.phase = pphase;
                Ok(Halt::NoEarlierHit)
            }
        }
    }
}

/// M58 B6: a hit of `summary`'s scans. `pc` is the breakpoint's address.
struct SumHit { pos: (usize, u64), thread: u32, pc: u64, x1: u64, x2: u64, text: Vec<String>, frames: J }

const SUMMARY_PANIC_CAP: usize = 16;
const SUMMARY_TAIL_LINES: usize = 20;

/// Whether a readable name is `core::panicking::assert_failed` itself: the bare name (legacy mangling, hash dropped)
/// or one instantiation of it (v0 mangling, `core::panicking::assert_failed::<i64, i64>`), and not
/// `assert_failed_inner`, the non-generic function it calls.
fn is_assert_failed(name: &str) -> bool {
    name == "core::panicking::assert_failed" || name.starts_with("core::panicking::assert_failed::")
}

/// M58 final review: the start of the `assert_failed` instantiation in a panic's backtrace (`bt`'s frames, as JSON):
/// the first frame `is_assert_failed` accepts, at its pc less its offset. A program has one instantiation per type
/// pair it asserts on, so the panic's own frame says which one failed.
fn assert_failed_start(frames: &J) -> Option<u64> {
    let J::Arr(fs) = frames else { return None };
    fs.iter().find_map(|f| {
        let J::Obj(kv) = f else { return None };
        let get = |k: &str| kv.iter().find(|(key, _)| *key == k).map(|(_, v)| v);
        let Some(J::Str(name)) = get("function") else { return None };
        if !is_assert_failed(name) { return None; }
        let (Some(J::Str(pc)), Some(J::UInt(off))) = (get("pc"), get("offset")) else { return None };
        u64::from_str_radix(pc.trim_start_matches("0x"), 16).ok()?.checked_sub(*off)
    })
}

impl Exec {
    /// The executable's addresses whose readable name (hash dropped) `pred` accepts, ascending. A raw name must
    /// contain `needle` first, so no name is demangled that cannot match.
    fn exe_addrs(&self, needle: &str, pred: impl Fn(&str) -> bool) -> Vec<u64> {
        let mut v: Vec<u64> = match self.syms_at(1).exe() {
            Some(t) => t.iter().filter(|(_, raw)| raw.contains(needle))
                .filter(|(_, raw)| pred(&self.readable_at(1, raw))).map(|(a, _)| a).collect(),
            None => Vec::new(),
        };
        v.sort_unstable();
        v.dedup();
        v
    }

    /// From the recording's start, `continue` with only `addrs` armed until the terminal. `cap` bounds the hits kept:
    /// one more than `cap` ends the scan early (`truncated`), and the run goes on to the terminal with nothing armed.
    /// With `frames`, each hit carries its backtrace. The terminal's report comes back with the hits.
    fn scan_hits(&mut self, addrs: &[u64], cap: usize, frames: bool) -> Result<(Vec<SumHit>, bool, ReplayReport), String> {
        self.reseek(1, 0)?;
        self.breakpoints = addrs.to_vec();
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut sink = std::io::sink();
        for _ in 0..(cap + 1) * 4 + 64 {
            match self.cmd_continue(&mut sink)? {
                Halt::Break => {
                    if hits.len() == cap {
                        truncated = true;
                        self.breakpoints.clear();
                        continue;
                    }
                    let (thread, pc) = (self.sess().current_thread(), self.sess().pc());
                    let (x1, x2) = self.sess().thread_ctx(thread as usize).map_or((0, 0), |c| (c.regs.x[1], c.regs.x[2]));
                    let (text, fr) = if frames {
                        let mut buf = Vec::new();
                        let f = self.cmd_bt(None, &mut buf)?;
                        let text = String::from_utf8_lossy(&buf).lines().filter(|l| l.starts_with('#')).map(str::to_string).collect();
                        (text, f.into_iter().find(|(k, _)| *k == "frames").map_or(J::Arr(Vec::new()), |(_, v)| v))
                    } else { (Vec::new(), J::Null) };
                    hits.push(SumHit { pos: (self.n, self.k), thread, pc, x1, x2, text, frames: fr });
                }
                // The addresses are the first image's: past an exec they name whatever the new image holds there, so
                // nothing stays armed and an exec'd program never shows a false panic.
                Halt::Exec { .. } => self.breakpoints.clear(),
                Halt::Terminal(r) => return Ok((hits, truncated, r)),
                h => return Err(format!("summary: unexpected stop {h:?}")),
            }
        }
        Err("summary: the scan did not reach the end of the recording".into())
    }

    /// M58 B6: how the run ended and every Rust panic, from the recording's start. The user's breakpoints and
    /// watches are set aside for it and come back; the cursor is left at the recording's end.
    pub(crate) fn cmd_summary<W: Write>(&mut self, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        let (bps, ws) = (std::mem::take(&mut self.breakpoints), std::mem::take(&mut self.watches));
        let r = self.summary_inner(out);
        self.breakpoints = bps;
        self.watches = ws;
        r
    }

    fn summary_inner<W: Write>(&mut self, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        let mut programs: Vec<String> = Vec::new();
        for (i, (e, _)) in self.epochs.iter().enumerate() {
            programs.push(if i == 0 { self.start_cands.first().cloned().unwrap_or_default() } else { String::from_utf8_lossy(&e.path).into_owned() });
        }
        if programs.is_empty() { programs.push(self.start_cands.first().cloned().unwrap_or_default()); }

        let mut notes: Vec<String> = Vec::new();
        let mut panic_at = self.exe_addrs("rust_panic", |r| r == "rust_panic" || r.ends_with("::rust_panic"));
        if panic_at.len() > 6 {
            notes.push(format!("{} rust_panic symbols; only the first 6 by address are armed", panic_at.len()));
            panic_at.truncate(6);
        }
        let (mut panics, truncated, mut report) = self.scan_hits(&panic_at, SUMMARY_PANIC_CAP, true)?;
        let mut asserts: Vec<Option<(u64, u64)>> = vec![None; panics.len()];
        // Each panic's own `assert_failed`, from its backtrace. A test binary has one instantiation per type pair it
        // asserts on, so arming every symbol of that name (the first six by address) missed the failing one, and under
        // v0 mangling no symbol has the bare name at all; both silently.
        let starts: Vec<Option<u64>> = panics.iter().map(|p| assert_failed_start(&p.frames)).collect();
        let mut assert_at: Vec<u64> = starts.iter().flatten().copied().collect();
        assert_at.sort_unstable();
        assert_at.dedup();
        if assert_at.len() > 6 {
            notes.push(format!("{} assert_failed instantiations among the panics; only the first 6 by address are armed, so the panics in the others have no operands", assert_at.len()));
            assert_at.truncate(6);
        }
        if !assert_at.is_empty() {
            // `scan_hits`'s truncated flag is dropped: 256 hits is enough. Only the panics' own instantiations are
            // armed, and `assert_failed` never returns (it panics), so each hit is followed on its thread by a
            // `rust_panic` hit. The panics listed are the first SUMMARY_PANIC_CAP, so the hits they pair with are among
            // the first SUMMARY_PANIC_CAP plus one per other thread inside a failing assert at that moment.
            let (ahits, _, r) = self.scan_hits(&assert_at, 256, false)?;
            report = r;
            let mut used = vec![false; ahits.len()];
            for (pi, p) in panics.iter().enumerate() {
                let Some(start) = starts[pi].filter(|s| assert_at.contains(s)) else { continue };
                // The latest unused entry of this panic's own assert_failed on its thread before the panic.
                if let Some(ai) = (0..ahits.len()).rev()
                    .find(|&i| !used[i] && ahits[i].pc == start && ahits[i].thread == p.thread && ahits[i].pos <= p.pos) {
                    used[ai] = true;
                    asserts[pi] = Some((ahits[ai].x1, ahits[ai].x2));
                }
            }
        }
        panics.truncate(SUMMARY_PANIC_CAP);

        // The cursor is at the terminal. M66 (D9): or at the last record of a recording without an ending, which
        // `ended` describes in place of `ending`, and whose end has no crash to show a backtrace of.
        let no_ending = self.ended_of(&report.outcome);
        let mut bt = Vec::new();
        let frames = if no_ending.is_some() { J::Arr(Vec::new()) } else {
            self.cmd_bt(None, &mut bt)?.into_iter().find(|(k, _)| *k == "frames").map_or(J::Arr(Vec::new()), |(_, v)| v)
        };
        // `bt`'s frame lines at the end, as a panic's are printed (a note line is left out, as it is there).
        let end_text: Vec<String> = String::from_utf8_lossy(&bt).lines().filter(|l| l.starts_with('#')).map(str::to_string).collect();
        let (end_pos, end_thread) = ((self.n, self.k), self.sess().current_thread());
        let (kind, ended, extra): (&str, String, Vec<(&'static str, J)>) = match &report.outcome {
            _ if no_ending.is_some() => ("ended", no_ending.as_ref().map(|e| e.how()).unwrap_or_default(), Vec::new()),
            Outcome::Exit { code } => ("exit", format!("exited with {code}"), vec![("code", J::UInt(*code))]),
            Outcome::Crash { sig, far, .. } => {
                let name = retrace_arch::signal_name(*sig);
                ("crash", format!("killed by {name}, fault at {far:#x}"), vec![("signal", J::Str(name)), ("fault_address", hex(*far))])
            }
            Outcome::Signal { sig } => {
                let name = retrace_arch::signal_name(*sig);
                ("signal", format!("killed by {name}"), vec![("signal", J::Str(name))])
            }
            o => return Err(format!("summary: the recording ends in {o:?}")),
        };
        let mut ending = vec![("kind", J::Str(kind.into()))];
        ending.extend(extra);
        ending.extend(self.state_fields().into_iter().filter(|(k, _)| *k != "source_note"));
        ending.push(("frames", frames));
        // `ending` for a recording that has its ending, `ended` for one that has none; never both.
        let ending_field = match &no_ending { Some(e) => ("ended", e.json()), None => ("ending", J::Obj(ending)) };

        let tail_of = |b: &[u8]| -> Vec<String> {
            let s = String::from_utf8_lossy(b).into_owned();
            let all: Vec<&str> = s.lines().collect();
            all[all.len().saturating_sub(SUMMARY_TAIL_LINES)..].iter().map(|l| l.to_string()).collect()
        };
        let (tail, out_tail) = (tail_of(&report.stderr), tail_of(&report.stdout));
        let threads: Vec<(u32, String, bool)> = self.sess().thread_summaries().into_iter().map(|t| (t.tid, format!("{:?}", t.state), t.is_current)).collect();

        let shown = if programs.iter().all(String::is_empty) { "(unknown)".to_string() } else { programs.join(" -> ") };
        line(out, format_args!("program: {shown}"))?;
        line(out, format_args!("ended: {ended}"))?;
        // Where a crash or a signal stopped the program: the thread, the position and its backtrace. An exit's
        // backtrace is the runtime's exit path, so it stays in JSON only.
        if kind != "exit" && no_ending.is_none() {
            line(out, format_args!("{kind} on thread {end_thread} at ({}, {})", end_pos.0, end_pos.1))?;
            for l in &end_text { line(out, format_args!("  {l}"))?; }
        }
        for (p, a) in panics.iter().zip(&asserts) {
            line(out, format_args!("panic on thread {} at ({}, {})", p.thread, p.pos.0, p.pos.1))?;
            for l in &p.text { line(out, format_args!("  {l}"))?; }
            if let Some((l, r)) = a { line(out, format_args!("  assert_eq! left operand at {l:#x}, right at {r:#x}"))?; }
        }
        if truncated { line(out, format_args!("(more than {SUMMARY_PANIC_CAP} panics; the rest are not listed)"))?; }
        for n in &notes { line(out, format_args!("note: {n}"))?; }
        // A libtest run prints a failing test's panic message on stdout (it captures the test's own stderr).
        if !out_tail.is_empty() {
            line(out, format_args!("stdout (last {SUMMARY_TAIL_LINES} lines):"))?;
            for l in &out_tail { line(out, format_args!("  {l}"))?; }
        }
        if !tail.is_empty() {
            line(out, format_args!("stderr (last {SUMMARY_TAIL_LINES} lines):"))?;
            for l in &tail { line(out, format_args!("  {l}"))?; }
        }
        line(out, format_args!("threads:"))?;
        for (t, s, cur) in &threads { line(out, format_args!("  {}thread {t}: {s}", if *cur { "* " } else { "  " }))?; }
        let children = self.children();
        if !children.is_empty() {
            line(out, format_args!("children:"))?;
            for c in children {
                line(out, format_args!("  child {} ({}) {}", c.pid, c.name(), c.ended))?;
                for p in &c.panics { line(out, format_args!("    panic at {}", crate::childsum::Child::panic_text(p)))?; }
                line(out, format_args!("    trace: {}", c.trace.display()))?;
            }
        }

        let jpanics = panics.iter().zip(&asserts).map(|(p, a)| {
            let mut o = vec![
                ("position", J::Arr(vec![J::UInt(p.pos.0 as u64), J::UInt(p.pos.1)])),
                ("thread", J::UInt(u64::from(p.thread))),
                ("frames", p.frames.clone()),
            ];
            if let Some((l, r)) = a { o.push(("assert", J::Obj(vec![("left", hex(*l)), ("right", hex(*r))]))); }
            J::Obj(o)
        }).collect();
        let mut v = vec![
            ("programs", J::Arr(programs.into_iter().map(J::Str).collect())),
            ending_field,
            ("panics", J::Arr(jpanics)),
            ("threads", J::Arr(threads.into_iter().map(|(t, s, cur)| J::Obj(vec![
                ("thread", J::UInt(u64::from(t))), ("state", J::Str(s)), ("current", J::Bool(cur))])).collect())),
            ("stderr_tail", J::Str(tail.join("\n"))),
            ("stdout_tail", J::Str(out_tail.join("\n"))),
            ("truncated", J::Bool(truncated)),
        ];
        if !notes.is_empty() { v.push(("notes", J::Arr(notes.into_iter().map(J::Str).collect()))); }
        let children = self.children();
        if !children.is_empty() { v.push(("children", J::Arr(children.iter().map(|c| c.to_json()).collect()))); }
        Ok(v)
    }

    /// M63b: the recording's direct recorded children, each summarised once per session.
    fn children(&mut self) -> &[crate::childsum::Child] {
        let trace: &Path = &self.trace;
        let nested = std::env::var_os("RETRACE_CHILD_SUMMARY").is_some();
        let cache = &mut self.cache;
        self.children.get_or_insert_with(|| {
            if nested { return Vec::new(); }
            let mut kids = crate::childsum::gather(trace);
            // M63d: each child's spawning thread, from this recording's own `posix_spawn` landmarks.
            if let Ok(t) = cache.decoded(trace) {
                let by_pid = crate::childsum::spawn_threads(t.events());
                for k in &mut kids { k.thread = by_pid.iter().find(|(p, _)| *p == k.pid).map(|(_, th)| *th); }
            }
            kids
        })
    }
}

/// The most panics `explain` digs into.
/// How many instructions back `explain` follows a value before it gives up on the window.
const CHASE_WINDOW: u64 = 8192;
/// How many copies of a value `explain` follows.
const CHASE_HOPS: usize = 8;
/// The most instructions, counted whole for every window, the chase steps before it gives up.
const CHASE_BUDGET: u64 = 200_000;

/// What `explain` made of a left operand that may be a string.
enum StrOp {
    /// Not a string.
    No,
    /// A string whose bytes could not be followed, and why.
    Missed(String),
    /// A string of `len` bytes at `p`; byte `i`, `byte`, is the first that differs from the right side.
    Found { p: u64, len: usize, i: usize, byte: u8, equal: bool },
}

/// Where `explain`'s chase of a value ended.
enum Chase {
    /// Read from `address`, whose last writer is `last_write`.
    Origin(Origin),
    /// Computed by the instruction at this position.
    Computed { pos: (u64, u64), loc: J },
    /// The chase could not start or go on, and why.
    Stuck(String),
    /// A search the chase relies on failed: retrace's own error, which `explain` returns.
    Bug(String),
}

/// `via` are the connections the chase crossed to get here, oldest first: each the hop's `address`, its `load` and its
/// `last_write` as the `received` report (without the nested search, which `last_write` carries on).
/// `copies` are the program's own copies the chase went through (`explain::own_copy`), in walk order, each with how many
/// of `via`'s crossings came before it.
struct Origin { address: u64, load: J, last_write: J, stopped: Option<String>, via: Vec<J>, copies: Vec<(usize, J)> }

/// `lw` with a `computed` field `{file, line}` from `loc`, when `loc` is in the same function as the store on another line.
fn with_computed(lw: J, loc: Option<&J>) -> J {
    use crate::explain::{get, get_str, get_u64};
    let (J::Obj(mut v), Some(loc)) = (lw.clone(), loc) else { return lw };
    let (file, line) = (get_str(loc, "file"), get_u64(loc, "line"));
    let named = get(loc, "function").is_some_and(|f| *f != J::Null);
    let same_fn = named && get(loc, "function") == get(&lw, "function");
    if let (true, Some(file), Some(line)) = (named, file, line) {
        let mut c = Vec::new();
        // A callee whose return value was stored is named; the writer's own function needs only the line.
        if !same_fn { c.push(("function", get(loc, "function").cloned().unwrap_or(J::Null))); }
        c.push(("file", J::Str(file.to_string())));
        c.push(("line", J::UInt(line)));
        if !same_fn || get(&lw, "line") != Some(&J::UInt(line)) || get_str(&lw, "file") != Some(file) {
            v.push(("computed", J::Obj(c)));
        }
    }
    J::Obj(v)
}

/// `c` at the end of `copies` after `crossings` crossings, unless the one before it is the same line on the same thread.
fn push_copy(copies: &mut Vec<(usize, J)>, crossings: usize, c: J) {
    let key = |j: &J| (get_of(j, "file").cloned(), get_of(j, "line").cloned(), get_of(j, "thread").cloned());
    if copies.last().is_some_and(|(n, p)| *n == crossings && key(p) == key(&c)) { return; }
    copies.push((crossings, c));
}

fn get_of<'a>(j: &'a J, key: &str) -> Option<&'a J> { crate::explain::get(j, key) }

/// `j`, an object, without its field `key`.
fn without(j: &J, key: &str) -> J {
    match j { J::Obj(v) => J::Obj(v.iter().filter(|(k, _)| *k != key).cloned().collect()), other => other.clone() }
}

const EXPLAIN_PANIC_CAP: usize = 3;
/// The most caller frames `explain` prints under a store.
const EXPLAIN_CALLERS: usize = 3;

/// `extra` laid over `base`: a field of a name `base` has replaces it.
fn overlay(mut base: Vec<(&'static str, J)>, extra: Vec<(&'static str, J)>) -> Vec<(&'static str, J)> {
    for (k, v) in extra {
        match base.iter_mut().find(|(bk, _)| *bk == k) { Some(slot) => slot.1 = v, None => base.push((k, v)) }
    }
    base
}

impl Exec {
    /// The type `T` of the left operand of the `assert_failed` instantiation starting at `start`, from the
    /// recorded program's debug info: lldb lists the instantiation's parameters, and `left` is a `&T`.
    fn assert_left_type(&self, start: u64) -> Result<String, String> {
        let image = self.epoch_image().map_err(|e| if e.is_empty() { "the program's path is not in the recording".into() }
                                                   else { e.trim_start_matches("retrace: ").to_string() })?;
        let lldb = crate::lldbcmd::lldb_usable()?;
        let arch = std::fs::read(&image).ok().and_then(|b| crate::source::arch_of(&b)).unwrap_or("arm64");
        let mut cmd = std::process::Command::new(lldb);
        cmd.args(["-x", "-b", "-a", arch, "-o", &format!("image lookup -v -a {start:#x}"), "--"]).arg(&image);
        let res = match crate::tool::run(&mut cmd, None, crate::tool::ATOS_SECS) {
            Ok(r) => r,
            Err(crate::tool::ToolError::TimedOut) => return Err(format!("lldb timed out after {} s", crate::tool::ATOS_SECS)),
            Err(e) => return Err(format!("lldb did not run: {e:?}")),
        };
        let text = format!("{}{}", String::from_utf8_lossy(&res.stdout), String::from_utf8_lossy(&res.stderr));
        crate::explain::left_type(&text).ok_or_else(|| "the debug info does not list the assert's left operand".to_string())
    }

    /// Whether the left operand at `addr` is a string and where its bytes are: its type says so, or the panic message's
    /// left value is a quoted string when the debug info has no type. The bytes are found by matching, never by a field order.
    fn string_operand(&mut self, n: usize, k: u64, addr: u64, ty: &Result<String, String>, message: Option<&str>) -> StrOp {
        use crate::explain::{find_string, first_difference, is_str_type, quoted_value};
        let left = message.and_then(|m| quoted_value(m, "left:"));
        let typed = ty.as_ref().is_ok_and(|t| is_str_type(t));
        if !(typed || ty.is_err() && left.is_some()) { return StrOp::No; }
        let missed = |why: &str| StrOp::Missed(format!("the operand is a string, but {why}"));
        let (Some(left), Some(right)) = (left, message.and_then(|m| quoted_value(m, "right:"))) else {
            return missed("the panic message does not show both sides as strings");
        };
        // Under `assert_ne!` the two sides are equal: byte 0 is followed, and the line says so.
        let equal = left == right && !left.is_empty();
        let i = if equal { 0 } else { first_difference(&left, &right) };
        if left.is_empty() { return missed("the left string is empty"); }
        if i >= left.len() { return missed("the left string is a prefix of the right one, so none of its bytes differs"); }
        if self.cmd_goto(n, k, &mut std::io::sink()).is_err() { return missed("the position could not be reached"); }
        let sess = self.sess();
        match find_string(&mut |va, len| sess.read_mem_prefix(va, len), addr, &left) {
            Some(p) => StrOp::Found { p, len: left.len(), i, byte: left[i], equal },
            None => missed(&format!("its {} bytes were not found at {addr:#x} or one pointer away", left.len())),
        }
    }

    /// The window of up to `CHASE_WINDOW` instructions that ends at `(n, k)`, single-stepped on thread `t`: each
    /// instruction's pc, word, general registers and condition flags before it, the last being the instruction at
    /// `(n, k)` itself.
    /// Returns the position of the first. Within one landmark only one thread runs, so these are its own, callees
    /// included.
    fn chase_window(&mut self, n: usize, k: u64, t: u32, spent: &mut u64) -> Result<(u64, Vec<crate::explain::Step>), String> {
        let k0 = k.saturating_sub(CHASE_WINDOW);
        // Reaching (n, k0) steps up to k0 instructions from the landmark's start (a cached checkpoint may spare some),
        // and the window steps the rest: k in all, counted whole so the worst case is bounded.
        *spent += k;
        if *spent > CHASE_BUDGET { return Err(format!("too far into the run ({} instructions)", *spent)); }
        self.reseek(n, k0)?;
        if self.sess().current_thread() != t { return Err(format!("thread {t} is not the one running at ({n}, {k0})")); }
        let mut steps = Vec::with_capacity((k - k0 + 1) as usize);
        for j in 0..=(k - k0) {
            let ctx = self.sess().thread_ctx(t as usize).ok_or_else(|| format!("no such thread: {t}"))?;
            let pc = ctx.regs.pc;
            let word = self.sess().read_mem(pc, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .ok_or_else(|| format!("the instruction at {pc:#x} is not readable"))?;
            let mut x = [0u64; 32];
            x[..31].copy_from_slice(&ctx.regs.x);
            x[31] = ctx.regs.sp_el0;
            let nzcv = ((ctx.regs.cpsr >> 28) & 0xf) as u8;
            steps.push(crate::explain::Step { pc, word, x, nzcv });
            if j < k - k0 { self.sess_mut().step_insns(1)?; }
        }
        Ok((k0, steps))
    }

    /// `function`, `file` and `line` of the instruction at `pc`, as the cursor's epoch names them.
    fn chase_loc(&self, pc: u64) -> J {
        let (f, _) = self.pc_fields(Some(pc));
        J::Obj(f.into_iter().filter(|(k, _)| matches!(*k, "function" | "file" | "line")).collect())
    }

    /// M62 T3b: follow the value the store at `(n, k)` on thread `t` wrote to `addr` (`size` bytes) back to the
    /// memory it was read from, through registers, spills, copies and `memcpy`, and name that memory's writer; and
    /// again from that writer if it too only copied the value, up to `CHASE_HOPS` times. Leaves the cursor at the
    /// last writer it found.
    fn chase_value(&mut self, n: usize, k: u64, t: u32, addr: u64, size: u64, hop0: usize) -> Chase {
        let (mut at, mut a) = ((n, k, t), addr);
        let mut spent = 0u64;
        let mut last: Option<Origin> = None;
        for hop in hop0..=CHASE_HOPS {
            let stuck = |last: Option<Origin>, why: String| match last {
                Some(o) => Chase::Origin(Origin { stopped: Some(why), ..o }),
                None => Chase::Stuck(why),
            };
            let walked = self.chase_window(at.0, at.1, at.2, &mut spent).and_then(|(k0, steps)| {
                let s = steps.len() - 1;
                crate::explain::walk(&steps, s, a, size).map(|w| (k0, steps, w))
            });
            let (k0, steps, w) = match walked { Ok(r) => r, Err(e) => return stuck(last, e) };
            match w {
                crate::explain::Walk::Computed { at: i } => {
                    let loc = self.chase_loc(steps[i].pc);
                    return match last {
                        // The value the last writer stored was made here: its line, when that is not the store's own.
                        Some(o) => Chase::Origin(Origin { last_write: with_computed(o.last_write, Some(&loc)), ..o }),
                        None => Chase::Computed { pos: (at.0 as u64, k0 + i as u64), loc },
                    };
                }
                crate::explain::Walk::Before => {
                    return stuck(last, if k0 == 0 { "the value came from before the last system call".into() }
                                       else { format!("the value came from before the {CHASE_WINDOW}-instruction window") });
                }
                crate::explain::Walk::Mem { addr: from, at: i } => {
                    if hop == CHASE_HOPS { return stuck(last, format!("it was copied more than {CHASE_HOPS} times")); }
                    let moved = self.cmd_goto(at.0, k0 + i as u64, &mut std::io::sink())
                        .and_then(|()| { let load = self.chase_loc(steps[i].pc);
                                         self.cmd_last_write(&Operand::Addr(from), Some(size), &mut std::io::sink()).map(|e| (load, e)) });
                    let (load, extra) = match moved { Ok(r) => r, Err(e) => return stuck(last, e) };
                    let mut lw = J::Obj(overlay(self.state_fields(), extra));
                    // M65 D9: a byte a read took from a stream the program wrote is followed across to the send's buffer: the
                    // chase goes on from the store that filled it, as one more hop. A relay (the sender's own bytes were
                    // received) is crossed too, each crossing counted against the hop limit.
                    let mut crossed: Vec<J> = Vec::new();
                    let mut src = from;
                    let mut relays = 0;
                    while get_of(&lw, "kind") == Some(&J::Str("received".into())) {
                        let Some(sl) = get_of(&lw, "sender_last_write").cloned() else { break };
                        let entry = |lw: &J| J::Obj(vec![("address", hex(from)), ("load", load.clone()), ("last_write", without(lw, "sender_last_write"))]);
                        let source = get_of(&lw, "sent").and_then(|s| crate::explain::get_str(s, "source_address"))
                            .and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok());
                        match (get_of(&sl, "kind"), source) {
                            (Some(J::Str(k)), Some(source)) if k == "store" => { crossed.push(entry(&lw)); src = source; lw = sl; break; }
                            (Some(J::Str(k)), _) if k == "received" && hop + relays < CHASE_HOPS => {
                                relays += 1;
                                crossed.push(entry(&lw));
                                match self.relay(&sl, size) {
                                    Ok(next) => lw = next,
                                    // A relay search that fails is a bug to report, not a place to stop quietly.
                                    Err(e) => return Chase::Bug(format!("following a relayed send: {e}")),
                                }
                            }
                            _ => break,
                        }
                    }
                    let next = match (get_of(&lw, "found"), get_of(&lw, "kind")) {
                        (Some(J::Bool(true)), Some(J::Str(k))) if k == "store" => {
                            let pos = match get_of(&lw, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => Some((n as usize, k)), _ => None }, _ => None };
                            let th = match get_of(&lw, "thread") { Some(J::UInt(t)) => Some(*t as u32), _ => None };
                            pos.zip(th)
                        }
                        _ => None,
                    };
                    let mut via = last.as_ref().map(|o| o.via.clone()).unwrap_or_default();
                    via.extend(crossed);
                    // The writer the chase goes on from is a copy; when the program's own line made it, that line is named.
                    let mut copies = last.as_ref().map(|o| o.copies.clone()).unwrap_or_default();
                    if next.is_some() { if let Some(c) = crate::explain::own_copy(&lw) { push_copy(&mut copies, via.len(), c); } }
                    last = Some(Origin { address: from, load, last_write: lw, stopped: None, via, copies });
                    match next {
                        Some(((wn, wk), wt)) => { at = (wn, wk, wt); a = src; }
                        None => return Chase::Origin(last.expect("just set")),
                    }
                }
            }
        }
        Chase::Stuck("the hop limit".into())
    }

    /// M65 D9: the sender-side half of a relay: `rl` is a `received` report that has `sent` but no `sender_last_write`
    /// (its search was the nested one). Search back from before its send for the bytes where the sender had them, and
    /// return `rl` with the answer in `sender_last_write`. Leaves the cursor where the search left it.
    fn relay(&mut self, rl: &J, size: u64) -> Result<J, String> {
        let sent = get_of(rl, "sent").ok_or("a received report without its send")?;
        let nw = match get_of(sent, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), _] => n as usize, _ => 0 }, _ => 0 };
        let source = crate::explain::get_str(sent, "source_address").and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
            .ok_or("a send without its source address")?;
        let size = if check_watch_len(size).is_ok() && check_watch_align(source, size).is_ok() { size } else { 1 };
        self.park_before_event(nw)?;
        let was = std::mem::replace(&mut self.nested, true);
        let found = self.cmd_last_write(&Operand::Addr(source), Some(size), &mut std::io::sink());
        self.nested = was;
        let sender = J::Obj(overlay(self.state_fields(), found?));
        Ok(J::Obj(overlay(match rl { J::Obj(v) => v.clone(), _ => Vec::new() }, vec![("sender_last_write", sender)])))
    }

    /// M62 T3: how the run ended, and for each of its first 3 panics the program's own frame, the left operand of a
    /// failing `assert_eq!` and the last write to it. Never fails for want of an operand: what it could not do it says.
    pub(crate) fn cmd_explain<W: Write>(&mut self, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        use crate::explain::{frame_loc, frame_text, get, get_str, get_u64, own_frame, pair_messages, panic_blocks, primitive_size};
        let summary = self.cmd_summary(&mut std::io::sink())?;
        let field = |k: &str| summary.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone());
        let ending = field("ending").unwrap_or(J::Null);
        // M66 (D9): a recording without an ending has `ended` in its summary, and no crash or exit to explain.
        let no_ending = field("ended").and_then(|j| crate::ending::Ended::from_json(&j));
        let panics = match field("panics") { Some(J::Arr(p)) => p, _ => Vec::new() };
        let tails = format!("{}\n{}", get_str_of(&summary, "stdout_tail"), get_str_of(&summary, "stderr_tail"));
        let own_locs: Vec<Option<(String, u64)>> = panics.iter().take(EXPLAIN_PANIC_CAP).map(|p| {
            let frames = get(p, "frames").cloned().unwrap_or(J::Null);
            let J::Arr(fs) = &frames else { return None };
            let f = fs.get(own_frame(&frames)?)?;
            Some((get_str(f, "file")?.to_string(), get_u64(f, "line")?))
        }).collect();
        let messages = pair_messages(&panic_blocks(&tails), &own_locs);
        let children: Vec<crate::childsum::Child> = self.children().to_vec();
        let threads: Vec<u32> = panics.iter().take(EXPLAIN_PANIC_CAP).filter_map(|p| get_u64(p, "thread")).map(|t| t as u32).collect();
        let mut children_listed = false;
        let trace = self.trace.display().to_string();
        let ask_of = |n: u64, k: u64| format!("retrace debug {trace} --script 'goto {n} {k}; bt'");
        let pos_of = |j: &J| match get(j, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (1, 0) }, _ => (1, 0) };

        let kind = if no_ending.is_some() { "ended".to_string() } else { get_str(&ending, "kind").unwrap_or("exit").to_string() };
        let ended = match kind.as_str() {
            "ended" => no_ending.as_ref().map(|e| e.how()).unwrap_or_default(),
            "exit" => format!("exited with {}", get_u64(&ending, "code").unwrap_or(0)),
            "crash" => format!("killed by {}, fault at {}", get_str(&ending, "signal").unwrap_or("a signal"), get_str(&ending, "fault_address").unwrap_or("?")),
            _ => format!("killed by {}", get_str(&ending, "signal").unwrap_or("a signal")),
        };
        line(out, format_args!("retrace: ended: {ended}"))?;
        let mut ask = format!("retrace debug {trace} --script 'summary'");
        let mut notes: Vec<String> = Vec::new();
        let mut jpanics: Vec<J> = Vec::new();

        if kind != "exit" && no_ending.is_none() {
            let t = get_u64(&ending, "thread").unwrap_or(0);
            let (n, k) = pos_of(&ending);
            let frames = get(&ending, "frames").cloned().unwrap_or(J::Null);
            let sig = get_str(&ending, "signal").unwrap_or("a signal");
            match get_str(&ending, "fault_address") {
                Some(a) => line(out, format_args!("retrace: crash on thread {t}: {sig} at fault address {a}"))?,
                None => line(out, format_args!("retrace: crash on thread {t}: {sig}"))?,
            }
            if let J::Arr(fs) = &frames {
                if let Some(f0) = fs.first() {
                    let pc = get_str(f0, "pc").unwrap_or("?");
                    line(out, format_args!("retrace:   #0 {pc} {}", frame_text(f0)))?;
                }
                if let Some(i) = own_frame(&frames).filter(|&i| i > 0) {
                    line(out, format_args!("retrace:   in {}", frame_text(&fs[i])))?;
                }
            }
            ask = ask_of(n, k);
        }

        for (pi, p) in panics.iter().take(EXPLAIN_PANIC_CAP).enumerate() {
            let t = get_u64(p, "thread").unwrap_or(0);
            let (n, k) = pos_of(p);
            let frames = get(p, "frames").cloned().unwrap_or(J::Null);
            let own = own_frame(&frames).and_then(|i| match &frames { J::Arr(fs) => fs.get(i).cloned(), _ => None });
            line(out, format_args!("retrace: panic on thread {t} at ({n}, {k})"))?;
            let mut jp = vec![("thread", J::UInt(t)), ("position", J::Arr(vec![J::UInt(n), J::UInt(k)]))];
            if let Some(m) = messages.get(pi).and_then(Option::as_ref) {
                // An assertion's message may hold blank lines: one prints as a bare `retrace:`, with no trailing spaces.
                for l in m.lines() { if l.is_empty() { line(out, format_args!("retrace:"))?; } else { line(out, format_args!("retrace:   {l}"))?; } }
                jp.push(("message", J::Str(m.clone())));
            }
            match &own {
                Some(f) => {
                    line(out, format_args!("retrace:   in {}", frame_text(f)))?;
                    jp.push(("frame", J::Obj(vec![("function", get(f, "function").cloned().unwrap_or(J::Null)),
                        ("file", get(f, "file").cloned().unwrap_or(J::Null)), ("line", get(f, "line").cloned().unwrap_or(J::Null))])));
                }
                None => line(out, format_args!("retrace:   no frame in the program's own code"))?,
            }
            let panic_ask = ask_of(n, k);
            if pi == 0 { ask = panic_ask.clone(); }

            // The left operand of a failing assert_eq!/assert_ne!.
            let left = get(p, "assert").and_then(|a| get_str(a, "left")).and_then(|l| u64::from_str_radix(l.trim_start_matches("0x"), 16).ok());
            if let Some(addr) = left {
                let ty = match assert_failed_start(&frames) {
                    Some(start) => self.assert_left_type(start),
                    None => Err("the panic's backtrace has no assert_failed frame".to_string()),
                };
                let mut op = vec![("address", hex(addr))];
                let orig_ty = ty.clone();
                let mut ty = ty;
                let mut size = ty.as_ref().ok().and_then(|t| primitive_size(t));
                // No type in the debug info (an `assert_failed` shared from the standard library has none): an integer
                // is told by the value the assert printed. The smallest size that holds it is the safe watch, since
                // any store to the whole variable covers those bytes.
                let mut from_value: Option<String> = None;
                if let (Err(why), Some(v)) = (&ty, messages.get(pi).and_then(Option::as_ref).and_then(|m| crate::explain::left_value(m))) {
                    if self.cmd_goto(n as usize, k, &mut std::io::sink()).is_ok() {
                        let bytes = self.sess().read_mem_prefix(addr, 8);
                        if let Some((s, tn)) = crate::explain::integer_size(&v, &bytes) {
                            let _ = why;
                            (ty, size, from_value) = (Ok(tn.to_string()), Some(s), Some(v));
                        }
                    }
                }
                // A string: its first byte that differs from the right side is the value followed.
                let mut faddr = addr;
                let mut string: Option<(u64, usize, usize, u8, bool)> = None;
                let mut string_note: Option<String> = None;
                if size.is_none() {
                    match self.string_operand(n as usize, k, addr, &orig_ty, messages.get(pi).and_then(Option::as_ref).map(String::as_str)) {
                        StrOp::Found { p, len, i, byte, equal } => {
                            string = Some((p, len, i, byte, equal));
                            faddr = p + i as u64;
                            size = Some(1);
                            ty = Ok("u8".to_string());
                        }
                        StrOp::Missed(why) => string_note = Some(why),
                        StrOp::No => {}
                    }
                }
                if let Some(why) = string_note { notes.push(why); }
                match (&ty, size) {
                    (Ok(t), Some(size)) => {
                        if let Some((p, len, i, byte, equal)) = string {
                            let shown = if byte.is_ascii() { format!("{:?}", byte as char) } else { format!("{byte:#04x}") };
                            op.push(("type", match &orig_ty { Ok(t) => J::Str(t.clone()), Err(_) => J::Null }));
                            op.push(("size", J::UInt(1)));
                            op.push(("string", J::Obj(vec![("address", hex(addr)), ("len", J::UInt(len as u64)), ("byte_index", J::UInt(i as u64)), ("byte_address", hex(p + i as u64))])));
                            line(out, format_args!("retrace:   left is a string of {len} bytes at {p:#x}; following byte {i} ({shown}), {}", if equal { "the strings are equal" } else { "the first that differs from right" }))?;
                        } else if let Some(v) = &from_value {
                            op.push(("type", J::Null));
                            op.push(("size", J::UInt(size)));
                            op.push(("size_from", J::Str("value".into())));
                            line(out, format_args!("retrace:   left is an integer at {addr:#x} (its type is not in the debug info; watching the {} that {} {v})", if size == 1 { "byte" } else { "bytes" }, if size == 1 { "holds" } else { "hold" }))?;
                        } else {
                            op.push(("type", J::Str(t.clone())));
                            op.push(("size", J::UInt(size)));
                            line(out, format_args!("retrace:   left is a value of type {t} at {addr:#x} ({size} bytes)"))?;
                        }
                        let found = self.cmd_goto(n as usize, k, &mut std::io::sink())
                            .and_then(|()| self.cmd_last_write(&Operand::Addr(faddr), Some(size), &mut std::io::sink()));
                        match found {
                            Ok(extra) => {
                                let lw = J::Obj(overlay(self.state_fields(), extra));
                                let temporary = get(&lw, "kind") == Some(&J::Str("store".into())) && own.as_ref().is_some_and(|o|
                                    get(o, "function") == get(&lw, "function") && get(o, "function").is_some_and(|f| *f != J::Null)
                                    && get(o, "file") == get(&lw, "file") && get(o, "line") == get(&lw, "line"));
                                let (sn, sk) = pos_of(&lw);
                                let stored = get(&lw, "found") == Some(&J::Bool(true)) && get_str(&lw, "kind") == Some("store");
                                // A store's value is followed back to the memory it was copied or read from.
                                let mut chase = if stored { Some(self.chase_value(sn as usize, sk, get_u64(&lw, "thread").unwrap_or(0) as u32, faddr, size, 0)) } else { None };
                                // The operand is itself in a receive buffer: the chase starts at the sender's store, as it
                                // does after a client-side copy, and the read is its first crossing (one hop).
                                if !stored && get_str(&lw, "kind") == Some("received") {
                                    let sl = get(&lw, "sender_last_write").cloned();
                                    let src = get(&lw, "sent").and_then(|s| get_str(s, "source_address"))
                                        .and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok());
                                    if let (Some(sl), Some(src)) = (sl, src) {
                                        if get_str(&sl, "kind") == Some("store") {
                                            let (p, th) = (pos_of(&sl), get_u64(&sl, "thread").unwrap_or(0) as u32);
                                            let entry = J::Obj(vec![("address", hex(faddr)), ("load", J::Null), ("last_write", without(&lw, "sender_last_write"))]);
                                            let sender_copy = crate::explain::own_copy(&sl);
                                            chase = Some(match self.chase_value(p.0 as usize, p.1, th, src, size, 1) {
                                                Chase::Origin(mut o) => {
                                                    o.via.insert(0, entry);
                                                    for c in &mut o.copies { c.0 += 1; }
                                                    if let Some(c) = sender_copy { o.copies.insert(0, (1, c)); }
                                                    Chase::Origin(o)
                                                }
                                                Chase::Computed { loc, .. } => Chase::Origin(Origin { address: src, load: J::Null, last_write: with_computed(sl, Some(&loc)), stopped: None, via: vec![entry], copies: vec![] }),
                                                Chase::Stuck(why) => Chase::Origin(Origin { address: faddr, load: J::Null, last_write: lw.clone(), stopped: Some(why), via: vec![], copies: vec![] }),
                                                bug @ Chase::Bug(_) => bug,
                                            });
                                        }
                                    }
                                }
                                if let Some(Chase::Bug(e)) = &chase { return Err(e.clone()); }
                                let tyname = ty.as_ref().map(String::as_str).unwrap_or("");
                                let no_source = |w: &J| get(w, "file").is_none_or(|f| *f == J::Null);
                                match chase {
                                    Some(Chase::Origin(o)) => {
                                        // Across a connection the read that took the bytes is the program's own: it is named first, the
                                        // sender's side after the `received from` line.
                                        let first = o.via.first();
                                        let at = first.and_then(|v| get(v, "address")).and_then(|a| match a { J::Str(s) => u64::from_str_radix(s.trim_start_matches("0x"), 16).ok(), _ => None }).unwrap_or(o.address);
                                        let load_shown = first.and_then(|v| get(v, "load")).unwrap_or(&o.load).clone();
                                        // Every copy the program's own code made, from the operand back: the operand's own first.
                                        let mut copies: Vec<(usize, J)> = Vec::new();
                                        if !temporary { if let Some(c) = crate::explain::own_copy(&lw) { copies.push((0, c)); } }
                                        let last_pos = get(&o.last_write, "position").cloned();
                                        let last_found = get(&o.last_write, "found") == Some(&J::Bool(true));
                                        // The origin's own writer is the `last write:` line below, not a copy.
                                        copies.extend(o.copies.iter().filter(|(_, c)| !(last_found && get(c, "position") == last_pos.as_ref())).cloned());
                                        let print_copy = |out: &mut W, c: &J| -> Result<(), String> {
                                            let th = get_u64(c, "thread").unwrap_or(0);
                                            let (cn, ck) = pos_of(c);
                                            line(out, format_args!("retrace:   copied by {} on thread {th}, ({cn}, {ck})", loc_text(c)))
                                        };
                                        let own_first = copies.first().is_some_and(|(n0, c)| *n0 == 0 && get(c, "position") == get(&lw, "position"));
                                        if own_first { print_copy(out, &copies[0].1)?; }
                                        if load_shown == J::Null { line(out, format_args!("retrace:   left came from {at:#x}"))?; }
                                        else { line(out, format_args!("retrace:   left came from {at:#x} (read in {})", loc_text(&load_shown)))?; }
                                        let (wn, wk) = pos_of(&o.last_write);
                                        // The crossings and the copies, in the order the chase met them.
                                        let rest = &copies[usize::from(own_first)..];
                                        for j in 0..=o.via.len() {
                                            for (_, c) in rest.iter().filter(|(b, _)| *b == j) { print_copy(out, c)?; }
                                            if let Some(r) = o.via.get(j).and_then(|v| get(v, "last_write")) { print_received(out, r)?; }
                                        }
                                        if get(&o.last_write, "found") == Some(&J::Bool(true)) {
                                            print_writer(out, &o.last_write, tyname, (wn, wk))?;
                                            children_after_read(out, &o.last_write, &children, &threads, &trace, &mut children_listed)?;
                                            if pi == 0 { ask = ask_of(wn, wk); }
                                        } else {
                                            line(out, format_args!("retrace:   no earlier write to it: it holds what it held when the program started"))?;
                                        }
                                        if let Some(why) = o.stopped.as_ref().filter(|_| no_source(&o.last_write)) {
                                            line(out, format_args!("retrace:   could not follow it further: {why}"))?;
                                        }
                                        op.push(("temporary", J::Bool(temporary)));
                                        let mut origin = vec![("address", hex(at)), ("load", o.load), ("last_write", o.last_write.clone())];
                                        if !o.via.is_empty() { origin.push(("via", J::Arr(o.via))); }
                                        if !copies.is_empty() { origin.push(("copies", J::Arr(copies.into_iter().map(|(_, c)| c).collect()))); }
                                        if let Some(why) = o.stopped { origin.push(("stopped", J::Str(why))); }
                                        op.push(("origin", J::Obj(origin)));
                                        op.push(("last_write", lw));
                                    }
                                    Some(Chase::Computed { pos, loc }) if temporary => {
                                        line(out, format_args!("retrace:   left was computed in {}: ask: {}", loc_text(&loc), ask_of(pos.0, pos.1)))?;
                                        op.push(("temporary", J::Bool(true)));
                                        op.push(("origin", J::Obj(vec![("computed", loc)])));
                                        op.push(("last_write", lw));
                                    }
                                    other => {
                                        let lw = match &other {
                                            Some(Chase::Computed { loc, .. }) if !temporary => with_computed(lw, Some(loc)),
                                            _ => lw,
                                        };
                                        if temporary {
                                            let loc = own.as_ref().and_then(frame_loc).unwrap_or_default();
                                            line(out, format_args!("retrace:   left is a value computed on the assert line ({loc}), not stored elsewhere: ask: {}", ask_of(sn, sk)))?;
                                        } else if get(&lw, "found") == Some(&J::Bool(true)) {
                                            print_writer(out, &lw, tyname, (sn, sk))?;
                                            children_after_read(out, &lw, &children, &threads, &trace, &mut children_listed)?;
                                            if pi == 0 { ask = ask_of(sn, sk); }
                                        } else {
                                            line(out, format_args!("retrace:   no earlier write to it: it holds what it held when the program started"))?;
                                        }
                                        if let Some(Chase::Stuck(why)) = other {
                                            if temporary || no_source(&lw) { line(out, format_args!("retrace:   could not follow it further: {why}"))?; }
                                        }
                                        op.push(("temporary", J::Bool(temporary)));
                                        op.push(("last_write", lw));
                                    }
                                }
                            }
                            Err(e) => {
                                line(out, format_args!("retrace:   could not find the last write: {e}"))?;
                                notes.push(format!("last-write: {e}"));
                            }
                        }
                    }
                    (Ok(t), None) => {
                        op.push(("type", J::Str(t.clone())));
                        line(out, format_args!("retrace:   left is a value of type {t} at {addr:#x}: watch one of its fields with last-write <field address> <size>"))?;
                    }
                    (Err(why), _) => {
                        op.push(("type", J::Null));
                        line(out, format_args!("retrace:   left is a value of unknown type at {addr:#x}: watch one of its fields with last-write <field address> <size>"))?;
                        notes.push(format!("the operand's type: {why}"));
                    }
                }
                jp.push(("operand", J::Obj(op)));
            }
            jpanics.push(J::Obj(jp));
        }
        if panics.len() > EXPLAIN_PANIC_CAP {
            line(out, format_args!("retrace: {} more panics not explained: summary lists them", panics.len() - EXPLAIN_PANIC_CAP))?;
        }
        // A child that ended badly, unless the lines above already listed every child.
        if !children_listed {
            let (bad, others) = crate::childsum::for_panics(&children, &threads, true);
            child_list(out, &bad, &trace)?;
            other_threads_line(out, others, &trace)?;
        }
        for n in &notes { line(out, format_args!("retrace:   note: {n}"))?; }
        line(out, format_args!("retrace:   ask: {ask}"))?;
        let end_field = match &no_ending { Some(e) => ("ended", e.json()), None => ("ending", ending) };
        let mut v = vec![end_field, ("panics", J::Arr(jpanics)), ("ask", J::Str(ask)),
                ("notes", J::Arr(notes.into_iter().map(J::Str).collect()))];
        if !children.is_empty() { v.push(("children", J::Arr(children.iter().map(|c| c.to_json()).collect()))); }
        Ok(v)
    }
}

/// `explain`'s lines for a recorded child: how it ended, its panic or what it printed on stderr, and the command that
/// debugs it.
fn child_lines<W: Write>(out: &mut W, c: &crate::childsum::Child) -> Result<(), String> {
    if let Some(p) = c.panics.first() {
        line(out, format_args!("retrace: child {} ({}) panicked at {}", c.pid, c.name(), crate::childsum::Child::panic_text(p)))?;
    } else {
        line(out, format_args!("retrace: child {} ({}) {}", c.pid, c.name(), c.ended))?;
        let lines: Vec<&str> = c.stderr_tail.lines().filter(|l| !l.trim().is_empty()).collect();
        for l in &lines[lines.len().saturating_sub(3)..] { line(out, format_args!("retrace:   stderr: {}", l.trim_end()))?; }
    }
    line(out, format_args!("retrace:   ask: retrace debug {}", c.trace.display()))
}

/// After `print_writer` named a `read`-family system call as the last write of the operand: the bytes came from a
/// file or a pipe, which `explain` does not follow, so with recorded children it lists them: the panicking threads'
/// children when they started any, else all of them, and one line counting the other threads' children.
fn children_after_read<W: Write>(out: &mut W, lw: &J, children: &[crate::childsum::Child], threads: &[u32], trace: &str, listed: &mut bool) -> Result<(), String> {
    use crate::explain::{get, get_str};
    let name = get(lw, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("");
    let read = matches!(name.strip_suffix("_nocancel").unwrap_or(name), "read" | "readv" | "pread" | "preadv");
    // A read from a connection to another program was named by its connection and recording (`outside_line`), not a file or a pipe.
    let connection = get(lw, "received").and_then(|r| get(r, "conn")).is_some_and(|c| *c != J::Null);
    if get_str(lw, "kind") != Some("syscall") || !read || children.is_empty() || *listed || connection { return Ok(()); }
    *listed = true;
    line(out, format_args!("retrace:   it was read from a file or pipe; this run's recorded children:"))?;
    let (all, others) = crate::childsum::for_panics(children, threads, false);
    child_list(out, &all, trace)?;
    other_threads_line(out, others, trace)
}

/// M63d: the line counting the children `explain` left out because other threads started them.
fn other_threads_line<W: Write>(out: &mut W, k: usize, trace: &str) -> Result<(), String> {
    match k {
        0 => Ok(()),
        1 => line(out, format_args!("retrace:   and 1 more child of another thread: retrace debug {trace}")),
        k => line(out, format_args!("retrace:   and {k} more children of other threads: retrace debug {trace}")),
    }
}

/// The most children `explain` describes; the rest are one line naming the command that lists them.
const EXPLAIN_CHILD_CAP: usize = 3;

/// `child_lines` for at most `EXPLAIN_CHILD_CAP` children, in the order given, then one line for the rest. The order
/// comes from `for_panics`: within the panicking threads' children the abnormal ones first, else the fallback list
/// in the kept traces' pid order.
fn child_list<W: Write>(out: &mut W, cs: &[&crate::childsum::Child], trace: &str) -> Result<(), String> {
    for c in cs.iter().take(EXPLAIN_CHILD_CAP) { child_lines(out, c)?; }
    if cs.len() > EXPLAIN_CHILD_CAP {
        line(out, format_args!("retrace:   and {} more: retrace debug {trace}", cs.len() - EXPLAIN_CHILD_CAP))?;
    }
    Ok(())
}

/// `function at file:line` of a `{function, file, line}` object, as much of it as there is.
fn loc_text(j: &J) -> String {
    let f = crate::explain::get_str(j, "function").unwrap_or("an unknown function");
    match (crate::explain::get_str(j, "file"), crate::explain::get_u64(j, "line")) {
        (Some(file), Some(l)) => format!("{f} at {file}:{l}"),
        _ => f.to_string(),
    }
}

/// M66 (D8): the `received` object of a byte another program sent: the descriptor read, the connection (`null` for a pipe a child holds), the
/// byte's offset in what that program sent and its recording. `recording` is the one recording that holds the other end and sent the byte, and
/// `null` when none does or more than one does; then `candidates` lists them. With no connection there is nothing to look for, so it is `null`.
fn outside_json(fd: u64, conn: Option<&retrace_trace::ConnAddrs>, offset: u64, peer: Option<&crate::peers::PeerLookup>) -> J {
    use crate::peers::{addr_text, PeerLookup};
    let path = |p: &std::path::Path| J::Str(p.to_string_lossy().into_owned());
    let mut v = vec![
        ("outside", J::Bool(true)),
        ("fd", J::UInt(fd)),
        ("conn", conn.map_or(J::Null, |c| J::Obj(vec![("local", J::Str(addr_text(&c.local))), ("peer", J::Str(addr_text(&c.peer)))]))),
        ("offset", J::UInt(offset)),
        ("recording", match peer { Some(PeerLookup::Found(p)) => path(p), _ => J::Null }),
    ];
    if let Some(PeerLookup::Many(ps)) = peer { v.push(("candidates", J::Arr(ps.iter().map(|p| path(p)).collect()))); }
    J::Obj(v)
}

/// M66 (D8): the sentence for a `received` object `outside_json` made, in `last-write`'s text and `explain`'s. A pipe a child holds names no
/// connection, so it keeps the older words.
fn outside_line(r: &J) -> String {
    use crate::explain::{get, get_str, get_u64};
    let Some(conn) = get(r, "conn").filter(|c| **c != J::Null) else {
        return format!("it came from outside the program (fd {})", get_u64(r, "fd").unwrap_or(0));
    };
    let mut text = format!("it came from another program over {} <-> {}, byte {} of what it sent",
        get_str(conn, "local").unwrap_or("unknown"), get_str(conn, "peer").unwrap_or("unknown"), get_u64(r, "offset").unwrap_or(0));
    match (get_str(r, "recording"), get(r, "candidates")) {
        (Some(p), _) => text += &format!("; its recording is {p}"),
        (None, Some(J::Arr(ps))) => {
            let all: Vec<&str> = ps.iter().filter_map(|p| match p { J::Str(s) => Some(s.as_str()), _ => None }).collect();
            text += &format!("; more than one recording holds that connection: {}", all.join(", "));
        }
        (None, _) => text += "; that program was not recorded",
    }
    text
}

/// M65 D9: the line saying a `received` last write's bytes came through a send inside the program.
fn print_received<W: Write>(out: &mut W, lw: &J) -> Result<(), String> {
    use crate::explain::{get, get_str, get_u64};
    let Some(sent) = get(lw, "sent") else { return Ok(()) };
    let call = get(sent, "syscall");
    let name = call.and_then(|s| get_str(s, "name")).unwrap_or("a send");
    let num = call.and_then(|s| get_u64(s, "number")).map_or(String::new(), |n| format!(" ({n})"));
    let pos = match get(sent, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (0, 0) }, _ => (0, 0) };
    line(out, format_args!("retrace:   received from {name}{num} on thread {}, ({}, {})", get_u64(sent, "thread").unwrap_or(0), pos.0, pos.1))
}

/// `explain`'s lines for a found last write `lw`, at `(n, k)`: a store with its value and callers, or a system call.
fn print_writer<W: Write>(out: &mut W, lw: &J, ty: &str, (sn, sk): (u64, u64)) -> Result<(), String> {
    use crate::explain::{bytes_of_hex, callers, decode_value, frame_text, get, get_str, get_u64};
    let thread = get_u64(lw, "thread").unwrap_or(0);
    match get_str(lw, "kind") {
        Some("store") => {
            let wf = match get(lw, "frames") { Some(J::Arr(fs)) => fs.first().cloned(), _ => None };
            let at = match (get_str(lw, "function"), crate::explain::frame_loc(lw)) {
                (Some(f), Some(l)) => format!("{f} at {l}"),
                (Some(f), None) => f.to_string(),
                _ => wf.as_ref().map_or_else(|| "an unknown function".into(), frame_text),
            };
            line(out, format_args!("retrace:   last write: {at} on thread {thread}, ({sn}, {sk})"))?;
            let dec = |key: &str| get_str(lw, key).and_then(bytes_of_hex).and_then(|b| decode_value(&b, ty));
            if let Some(after) = dec("value_after") {
                let before = dec("value_before").map_or(String::new(), |b| format!(" (before: {b})"));
                line(out, format_args!("retrace:     value after: {after}{before}"))?;
            }
            if let Some(c) = get(lw, "computed") {
                if let (Some(f), Some(l)) = (get_str(c, "file"), get_u64(c, "line")) {
                    match get_str(c, "function") {
                        Some(func) => line(out, format_args!("retrace:     computed in {func} at {f}:{l}"))?,
                        None => line(out, format_args!("retrace:     computed at {f}:{l}"))?,
                    }
                }
            }
            let fr = get(lw, "frames").cloned().unwrap_or(J::Null);
            for c in callers(&fr, EXPLAIN_CALLERS) { line(out, format_args!("retrace:     called from {c}"))?; }
        }
        // M65 D9: the bytes came through a stream the program wrote: the send, then the sender's own last write.
        Some("received") => {
            print_received(out, lw)?;
            match get(lw, "sender_last_write") {
                Some(sl) if get(sl, "found") == Some(&J::Bool(true)) => {
                    let pos = match get(sl, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (sn, sk) }, _ => (sn, sk) };
                    print_writer(out, sl, ty, pos)?;
                }
                Some(_) => line(out, format_args!("retrace:   no earlier write to the sent bytes: they held what they held when the program started"))?,
                None => {}
            }
        }
        _ => {
            let name = get(lw, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("a system call");
            line(out, format_args!("retrace:   last write: syscall {name} on thread {thread}, ({sn}, {sk})"))?;
            // M66: a read of another program's bytes says over which connection, at which offset, and in whose recording.
            if let Some(r) = get(lw, "received").filter(|r| get(r, "outside") == Some(&J::Bool(true))) {
                line(out, format_args!("retrace:   {}", outside_line(r)))?;
            }
        }
    }
    Ok(())
}

/// A string field of a command's extra fields, or "".
fn get_str_of(fields: &[(&'static str, J)], key: &str) -> String {
    match fields.iter().find(|(k, _)| *k == key) { Some((_, J::Str(s))) => s.clone(), _ => String::new() }
}

/// Output mode of a script run (M58 B1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { Text, Json }

/// Execute a `;`-separated debugger script against `trace`, writing the transcript to `out`. Parses
/// the whole script up front (a syntax error aborts before any output/VM work → the CLI exits 5),
/// then echoes and runs each command in order.
#[allow(dead_code)] // kept as the text-mode entry (M58 B1)
pub fn run_script(trace: &Path, script: &str, out: &mut impl Write) -> Result<(), String> {
    run_script_mode(trace, script, Mode::Text, out)
}

fn emit(out: &mut impl Write, j: J) -> Result<(), String> {
    let mut s = j.render();
    s.push('\n');
    out.write_all(s.as_bytes()).map_err(|e| format!("write error: {e}"))
}

/// `run_script` with a mode. In JSON mode each command is one line: its captured text lines in
/// `output`, then `state_fields`, then the command's extra fields. A failure prints its own
/// `ok:false` line before the error is returned.
pub fn run_script_mode(trace: &Path, script: &str, mode: Mode, out: &mut impl Write) -> Result<(), String> {
    let cmds = match parse_script(script) {
        Ok(c) => c,
        Err(e) => {
            if mode == Mode::Json {
                emit(out, J::Obj(vec![("command", J::Null), ("ok", J::Bool(false)), ("error", J::Str(e.clone()))]))?;
            }
            return Err(e);
        }
    };
    let segs: Vec<&str> = segments(script).collect(); // echo the exact source segment text
    let mut ex = match Exec::new(trace) {
        Ok(ex) => ex,
        Err(e) => {
            if mode == Mode::Json {
                emit(out, J::Obj(vec![("command", J::Null), ("ok", J::Bool(false)), ("error", J::Str(e.clone()))]))?;
            }
            return Err(e);
        }
    };
    for (seg, cmd) in segs.iter().zip(&cmds) {
        match mode {
            Mode::Text => {
                line(out, format_args!("> {seg}"))?;
                ex.exec(cmd, out)?;
            }
            Mode::Json => {
                let mut buf = Vec::new();
                match ex.exec_structured(cmd, &mut buf) {
                    Ok(extra) => {
                        let text = String::from_utf8_lossy(&buf);
                        let lines = text.lines().map(|l| J::Str(l.to_string())).collect();
                        let mut o = vec![("command", J::Str(seg.to_string())), ("ok", J::Bool(true)), ("output", J::Arr(lines))];
                        o.extend(ex.state_fields());
                        for (k, v) in extra { // an extra field of a state field's name replaces it
                            match o.iter_mut().find(|(ok, _)| *ok == k) { Some(slot) => slot.1 = v, None => o.push((k, v)) }
                        }
                        emit(out, J::Obj(o))?;
                    }
                    Err(e) => {
                        emit(out, J::Obj(vec![("command", J::Str(seg.to_string())), ("ok", J::Bool(false)), ("error", J::Str(e.clone()))]))?;
                        return Err(e);
                    }
                }
            }
        }
    }
    Ok(())
}

impl Exec {
    /// Today's `exec` into `out`, plus the extra fields a command contributes (none yet; B2-B6 add them).
    pub fn exec_structured(&mut self, cmd: &Cmd, out: &mut Vec<u8>) -> Result<Vec<(&'static str, J)>, String> {
        if let Cmd::Bt(tid) = cmd { return self.cmd_bt(*tid, out); }
        if let Cmd::LastWrite(op, len) = cmd { return self.cmd_last_write(op, *len, out); }
        if let Cmd::Summary = cmd { return self.cmd_summary(out); }
        if let Cmd::Explain = cmd { return self.cmd_explain(out); }
        self.exec(cmd, out)?;
        Ok(Vec::new())
    }

    /// The cursor as JSON: `position`, `thread`, `pc`, `function`. The one place these are built.
    pub fn state_fields(&self) -> Vec<(&'static str, J)> {
        let mut v = vec![
            ("position", J::Arr(vec![J::UInt(self.n as u64), J::UInt(self.k)])),
            ("thread", J::UInt(u64::from(self.sess().current_thread()))),
        ];
        let (fields, note) = self.pc_fields(Some(self.sess().pc()));
        v.extend(fields);
        if let Some(n) = note { v.push(("source_note", J::Str(n))); }
        v
    }

    /// `pc`, `function`, `offset`, `file` and `line` for `pc` in the cursor's epoch (all null for `None`), and the
    /// note explaining a missing line. As a `bt` frame has them: the readable name alone, and the offset into it as
    /// its own field.
    fn pc_fields(&self, pc: Option<u64>) -> (Vec<(&'static str, J)>, Option<String>) {
        let Some(pc) = pc else {
            return (vec![("pc", J::Null), ("function", J::Null), ("offset", J::Null), ("file", J::Null), ("line", J::Null)], None);
        };
        let name = self.pc_name(self.n, pc);
        let (lines, note) = self.source_lines(&[pc]);
        let (file, line) = match lines.into_iter().next().flatten() {
            Some((f, l)) => (J::Str(f), J::UInt(u64::from(l))),
            None => (J::Null, J::Null),
        };
        let mut v = vec![("pc", hex(pc)), ("function", name.function.map_or(J::Null, J::Str)),
                         ("offset", name.offset.map_or(J::Null, J::UInt)), ("file", file), ("line", line)];
        if let Some(lib) = name.library { v.push(("library", J::Str(lib))); }
        (v, note)
    }

    /// M58 B3: `(file, line)` per pc in the cursor's epoch, plus the note explaining an absence. The epoch's
    /// `SourceMap` is built on the first call that reaches it, from the image `resolve_image` trusts (the
    /// recorded `LC_UUID`; candidates are the recorded path, then the trace's directory). At most one note
    /// comes back per call, and only when a pc inside the executable got no line.
    /// The cursor's program on disk: the first candidate path whose file has the recorded `LC_UUID` (the recorded
    /// path, then the trace's directory). `Err` is the one line explaining why none does, or empty with no candidate.
    fn epoch_image(&self) -> Result<String, String> {
        let e = self.epoch_index();
        let cands: Vec<String> = if e == 0 { self.start_cands.clone() }
            else { self.epochs.get(e).map(|(ep, _)| String::from_utf8_lossy(&ep.path).into_owned()).into_iter().collect() };
        let trace_dir = match self.trace.parent() { Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(), _ => std::path::PathBuf::from(".") };
        crate::image::resolve_for_source(&cands, &trace_dir, crate::image::recorded_uuid(self.sess()))
    }

    pub(crate) fn source_lines(&self, pcs: &[u64]) -> (Vec<Option<(String, u32)>>, Option<String>) {
        let e = self.epoch_index();
        let mut maps = self.sources.borrow_mut();
        let Some(slot) = maps.get_mut(e) else { return (vec![None; pcs.len()], None) };
        if slot.is_none() {
            let want = crate::image::recorded_uuid(self.sess());
            let image = self.epoch_image();
            let text_end = self.syms_at(self.n).exe().map_or(0, |t| t.text_end());
            *slot = Some(crate::source::SourceMap::new(image, want, text_end));
        }
        slot.as_ref().map_or((vec![None; pcs.len()], None), |m| m.lines(pcs))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn other_threads_line_counts_the_children_of_other_threads() {
        let text = |k| { let mut v = Vec::new(); other_threads_line(&mut v, k, "t.retrace").unwrap(); String::from_utf8(v).unwrap() };
        assert_eq!(text(0), "");
        assert_eq!(text(1), "retrace:   and 1 more child of another thread: retrace debug t.retrace\n");
        assert_eq!(text(2), "retrace:   and 2 more children of other threads: retrace debug t.retrace\n");
    }

    use super::*;

    fn frame(function: Option<&str>, pc: u64, offset: Option<u64>) -> J {
        J::Obj(vec![("pc", hex(pc)), ("function", function.map_or(J::Null, |f| J::Str(f.into()))),
            ("offset", offset.map_or(J::Null, J::UInt))])
    }

    #[test] fn explain_describes_three_children_and_counts_the_rest() {
        let kid = |pid: u64| crate::childsum::Child { pid, program: "/p/clitool".into(), trace: format!("/d/t.child-{pid}.retrace").into(),
            ended: "exited 2".into(), code: Some(2), signal: None, panics: Vec::new(), stderr_tail: String::new(), thread: None };
        let kids: Vec<crate::childsum::Child> = (1..=5).map(kid).collect();
        let refs: Vec<&crate::childsum::Child> = kids.iter().collect();
        let mut out = Vec::new();
        child_list(&mut out, &refs, "/d/t.retrace").unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.matches("retrace: child ").count(), 3, "{text}");
        assert!(text.contains("child 1 ") && text.contains("child 3 ") && !text.contains("child 4 "), "{text}");
        assert!(text.ends_with("retrace:   and 2 more: retrace debug /d/t.retrace\n"), "{text}");
        let mut out = Vec::new();
        child_list(&mut out, &refs[..3], "/d/t.retrace").unwrap();
        assert!(!String::from_utf8(out).unwrap().contains("more"));
    }

    #[test] fn a_panic_s_own_assert_failed_is_its_function_start() {
        // The readme's ledger panic: assert_failed_inner first (not it), then assert_failed+0x54.
        let legacy = J::Arr(vec![
            frame(Some("__rustc::rust_panic"), 0x100077ba8, Some(0)),
            frame(Some("core::panicking::assert_failed_inner"), 0x100079028, Some(0xbc)),
            frame(Some("core::panicking::assert_failed"), 0x100073308, Some(0x54)),
            frame(Some("core::panicking::assert_failed"), 0x100074000, Some(0x10)),
        ]);
        assert_eq!(assert_failed_start(&legacy), Some(0x100073308 - 0x54));
        // v0 mangling: the instantiation's readable name carries its type arguments.
        let v0 = J::Arr(vec![frame(Some("core::panicking::assert_failed::<i64, i64>"), 0x100002010, Some(0x10))]);
        assert_eq!(assert_failed_start(&v0), Some(0x100002000));
        // No assert_failed frame (a plain `panic!`), a frame without a symbol, and no frames: none.
        let plain = J::Arr(vec![frame(Some("core::panicking::panic_fmt"), 0x10, Some(4)), frame(None, 0x20, None)]);
        assert_eq!(assert_failed_start(&plain), None);
        assert_eq!(assert_failed_start(&J::Arr(Vec::new())), None);
        assert!(!is_assert_failed("core::panicking::assert_failed_inner"));
    }

    #[test] fn parses_commands() {
        let cs = parse_script("break 0x1804af834; continue; reverse-stepi 2; x 0x1000 16; where").unwrap();
        assert_eq!(cs, vec![Cmd::Break(Operand::Addr(0x1804af834)), Cmd::Continue, Cmd::ReverseStepi(2),
                            Cmd::Examine(0x1000, 16), Cmd::Where]);
    }
    #[test] fn stepi_defaults_to_one() {
        assert_eq!(parse_script("stepi").unwrap(), vec![Cmd::Stepi(1)]);
        assert_eq!(parse_script("reverse-stepi").unwrap(), vec![Cmd::ReverseStepi(1)]);
    }
    #[test] fn rejects_unknown_verbs() {
        // An unknown VERB stays a parse error under M20 (S3). Only the *operand* rule changed, and
        // these two cases used to sit in one test where they read as the same thing; they are not.
        assert!(parse_script("frobnicate").is_err());
        assert!(parse_script("threads x").is_err(), "`threads` takes no arguments");
    }

    #[test]
    fn exec_text_names_the_exec() {
        assert_eq!(no_write_since_exec(0x1000, 7), "no write to 0x1000 since the exec at (7, 0)");
    }

    #[test]
    fn goto_parses_three_spellings() {
        for t in ["goto 3 5", "goto (3, 5)", "goto 3:5", "goto (3,5)"] {
            assert_eq!(parse_script(t).unwrap(), vec![Cmd::Goto(3, 5)], "{t}");
        }
        for t in ["goto", "goto 3", "goto 3 x", "goto a:b", "goto 1 2 3", "goto 0 1", "goto -1 2"] {
            assert!(parse_script(t).is_err(), "{t}");
        }
    }

    #[test]
    fn last_write_parses_len_and_alignment() {
        assert_eq!(parse_script("last-write 0x1000").unwrap(), vec![Cmd::LastWrite(Operand::Addr(0x1000), None)]);
        assert_eq!(parse_script("last-write 0x1004 4").unwrap(), vec![Cmd::LastWrite(Operand::Addr(0x1004), Some(4))]);
        assert_eq!(parse_script("last-write rust_panic 1").unwrap(), vec![Cmd::LastWrite(Operand::Sym("rust_panic".into()), Some(1))]);
        assert_eq!(parse_script("last-write app.insert").unwrap(), vec![Cmd::LastWrite(Operand::Sym("app.insert".into()), None)]);
        assert!(parse_script("last-write 0x1000 3").is_err(), "bad len");
        assert!(parse_script("last-write 0x1004").is_err(), "8-byte misaligned");
        assert!(parse_script("last-write").is_err() && parse_script("last-write 0x1000 8 8").is_err());
    }

    // -------------------------------------------------------------------------------------------
    // M20: operand classification. The rule, in order (S2/S4):
    //   1. `0x`/`0X` prefix        => address, always
    //   2. parses completely as hex => address   (this is what keeps existing scripts working)
    //   3. otherwise                => symbol name
    // -------------------------------------------------------------------------------------------

    #[test] fn a_prefixed_or_bare_hex_operand_is_still_an_address() {
        // Rule 1 and rule 2. This is the backward-compatibility guarantee: every debug script that
        // worked before M20 parses to exactly the same Cmd afterwards.
        assert_eq!(parse_script("break 0x1000").unwrap(), vec![Cmd::Break(Operand::Addr(0x1000))]);
        assert_eq!(parse_script("break 1000").unwrap(), vec![Cmd::Break(Operand::Addr(0x1000))]);
        assert_eq!(parse_script("delete 0x1000").unwrap(), vec![Cmd::Delete(Operand::Addr(0x1000))]);
    }

    #[test] fn a_non_hex_operand_is_now_a_symbol_name() {
        // REPLACES the old `assert!(parse_script("break zzz").is_err())` (S3). That assertion was
        // the single one whose meaning M20 changes, so it is replaced by the new rule rather than
        // deleted — deleting it would have shipped the rule untested.
        assert_eq!(parse_script("break zzz").unwrap(), vec![Cmd::Break(Operand::Sym("zzz".into()))]);
        assert_eq!(parse_script("break _main").unwrap(), vec![Cmd::Break(Operand::Sym("_main".into()))]);
        assert_eq!(parse_script("delete _child").unwrap(),
                   vec![Cmd::Delete(Operand::Sym("_child".into()))]);
        // A mangled Rust name is just a name; no demangler is involved (M3).
        assert_eq!(parse_script("break _ZN4core3ptrE").unwrap(),
                   vec![Cmd::Break(Operand::Sym("_ZN4core3ptrE".into()))]);
    }

    #[test] fn an_all_hex_token_is_an_address_even_when_it_looks_like_a_name() {
        // The documented collision: `deadbeef` is valid hex AND a valid identifier, and rule 2 wins
        // so that existing scripts keep working. A symbol genuinely named `deadbeef` is unreachable;
        // Mach-O's leading underscore means the realistic form `_deadbeef` is not.
        assert_eq!(parse_script("break deadbeef").unwrap(),
                   vec![Cmd::Break(Operand::Addr(0xdeadbeef))]);
        assert_eq!(parse_script("break _deadbeef").unwrap(),
                   vec![Cmd::Break(Operand::Sym("_deadbeef".into()))]);
    }
    #[test] fn empty_segments_are_skipped() {
        assert_eq!(parse_script("regs;; where ;").unwrap(), vec![Cmd::Regs, Cmd::Where]);
    }
    #[test] fn parses_watch_and_unwatch() {
        assert_eq!(parse_script("watch 0x1000").unwrap(), vec![Cmd::Watch(0x1000, 8, None)]);
        assert_eq!(parse_script("watch 0x1004 4; unwatch 0x1004").unwrap(),
                   vec![Cmd::Watch(0x1004, 4, None), Cmd::Unwatch(0x1004)]);
    }
    #[test] fn rejects_bad_watch_len_and_alignment() {
        assert!(parse_script("watch 0x1000 3").unwrap_err().contains("must be 1, 2, 4, or 8"));
        assert!(parse_script("watch 0x1001 8").unwrap_err().contains("8-byte aligned"));
        assert!(parse_script("watch").is_err());
        assert!(parse_script("watch 0x1000 8 extra").is_err());
    }
    #[test] fn parses_watch_thread_scope() {
        // `thread <n>` composes with an omitted OR present `len`.
        assert_eq!(parse_script("watch 0x1000 thread 1").unwrap(), vec![Cmd::Watch(0x1000, 8, Some(1))]);
        assert_eq!(parse_script("watch 0x1000 4 thread 2").unwrap(), vec![Cmd::Watch(0x1000, 4, Some(2))]);
        assert!(parse_script("watch 0x1000 thread").unwrap_err().contains("requires a thread id"));
        assert!(parse_script("watch 0x1000 thread abc").unwrap_err().contains("bad thread id"));
        assert!(parse_script("watch 0x1000 thread 1 extra").is_err());
    }
    #[test] fn parses_threads_and_regs_of() {
        assert_eq!(parse_script("threads").unwrap(), vec![Cmd::Threads]);
        assert_eq!(parse_script("regs").unwrap(), vec![Cmd::Regs]);
        assert_eq!(parse_script("regs 3").unwrap(), vec![Cmd::RegsOf(3)]);
        assert_eq!(parse_script("bt; bt 2").unwrap(), vec![Cmd::Bt(None), Cmd::Bt(Some(2))]);
        assert!(parse_script("bt x").is_err() && parse_script("bt 1 2").is_err());
        assert!(parse_script("regs 1 2").is_err(), "`regs` takes at most one operand");
        assert!(parse_script("regs abc").is_err(), "a thread id must parse as u32");
        assert!(parse_script("threads x").is_err(), "`threads` takes no arguments");
    }

    #[test] fn watched_of_names_the_range_a_wider_store_covers() {
        let ws = [(0xa01722ac8u64, 8u64)];
        assert_eq!(watched_of(&ws, 0xa01722ac8), 0xa01722ac8, "exact");
        assert_eq!(watched_of(&ws, 0xa01722acc), 0xa01722ac8, "inside the range");
        // t0 M5/M7: rung 8's writers report FAR 0xa01722ac0, 8 below the watched qword. The Arm ARM
        // puts a watchpoint's FAR in the same naturally aligned block (at most the 64-byte DC ZVA
        // block) as a watched address the store wrote, so these FARs can come from a covering store:
        assert_eq!(watched_of(&ws, 0xa01722ac0), 0xa01722ac8, "16-byte stp, 8 below");
        assert_eq!(watched_of(&ws, 0xa01722ae0), 0xa01722ac8, "DC ZVA, 24 above in the same 64-byte block");
        assert_eq!(watched_of(&ws, 0xa01722aff), 0xa01722ac8, "DC ZVA, the block's last byte");
        // ...and these cannot: each lies in the 64-byte block BELOW the range's. A 32-byte `stp q`
        // based at 0xa01722ab0 does cover the range, but it reports a FAR inside the range's block,
        // never its own base. Both keep the honest fallback.
        assert_eq!(watched_of(&ws, 0xa01722ab0), 0xa01722ab0, "24 below, previous block: fallback");
        assert_eq!(watched_of(&ws, 0xa01722a90), 0xa01722a90, "56 below, previous block: fallback");
        assert_eq!(watched_of(&ws, 0xa01722b40), 0xa01722b40, "out of reach: the honest fallback, unchanged");
    }

    // -------------------------------------------------------------------------------------------
    // M40: VM-driving tests on the repo-owned WATCHSWEEP fixture. They live here, not in an e2e
    // file, because what they assert (the checkpoint cache's seek count and the trace decode count)
    // is internal to the debugger and invisible through the CLI.
    // -------------------------------------------------------------------------------------------

    fn record_watchsweep(tag: &str) -> std::path::PathBuf {
        let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::WATCHSWEEP).unwrap());
        let trace = std::env::temp_dir()
            .join(format!("retrace-m40-{tag}-{}.bin", std::process::id()));
        retrace_core::record(&loaded, &trace).expect("record watchsweep");
        trace
    }

    /// `&buf[40]`, from the recorded write(1, target, 8).
    fn watchsweep_target(trace: &Path) -> u64 {
        let mut s = retrace_core::ReplaySession::open(trace).unwrap();
        loop {
            if let Some((4, args)) = s.peek_syscall() {
                if args[0] == 1 { return args[1]; }
            }
            s.advance().unwrap();
        }
    }

    fn run_cmds(ex: &mut Exec, script: &str, sink: &mut Vec<u8>) {
        for cmd in parse_script(script).unwrap() { ex.exec(&cmd, sink).unwrap(); }
    }

    #[test] fn reverse_continue_makes_at_most_three_seeks_whatever_the_hits() {
        let trace = record_watchsweep("seeks");
        let t = watchsweep_target(&trace);
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, &format!("continue; watch 0x{t:x}"), &mut sink);
        let before = ex.cache.seeks();
        ex.exec(&Cmd::ReverseContinue, &mut sink).unwrap();
        let seeks = ex.cache.seeks() - before;
        let text = String::from_utf8_lossy(&sink).into_owned();
        assert!(text.contains(&format!("hit watch 0x{t:x} (write at ")), "{text}");
        // Spec §3b: the scan, the resolution and the park. Pre-M40 this paid two seeks per run of
        // the sweeping store between each resume point and each real hit.
        assert!(seeks <= 3, "one reverse-continue made {seeks} seeks:\n{text}");
    }

    #[test] fn a_debug_session_decodes_its_trace_once() {
        let trace = record_watchsweep("decodes");
        let t = watchsweep_target(&trace); // decodes on its own; the baseline is taken after it
        let d0 = retrace_trace::decode_count();
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, &format!("continue; watch 0x{t:x}; reverse-continue; stepi; reverse-stepi"), &mut sink);
        let decodes = retrace_trace::decode_count() - d0;
        // Spec §3e: every session the debugger opens, and M19's symbol table, share one decode.
        assert_eq!(decodes, 1, "a debug session decoded its trace {decodes} times:\n{}",
                   String::from_utf8_lossy(&sink));
    }

    #[test] fn hits_order_syscall_write_then_breakpoint_then_watch() {
        // M41 §3b: the hardware's own order at one coordinate, and the tuple order the cursor
        // compares with.
        assert!(Phase::Sys < Phase::Bp && Phase::Bp < Phase::Watch);
        assert!((4usize, 0u64, Phase::Watch) < (4, 1, Phase::Sys), "K dominates the phase");
        assert!((3usize, 9u64, Phase::Watch) < (4, 0, Phase::Sys), "N dominates K");
    }

    #[test] fn a_breakpoint_you_stepped_onto_is_reported_in_neither_direction() {
        // M41 R4 (gdb's rule): arriving by `stepi` puts the cursor AT the breakpoint phase, so
        // `continue` goes to the next pass and `reverse-continue` finds nothing earlier.
        let trace = record_watchsweep("arrival");
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, "stepi 8", &mut sink);
        let store = ex.sess().pc(); // the sweeping store's first pass
        run_cmds(&mut ex, &format!("break 0x{store:x}"), &mut sink);
        assert_eq!((ex.n, ex.k, ex.phase), (1, 8, Phase::Bp));
        run_cmds(&mut ex, "continue", &mut sink);
        let text = String::from_utf8_lossy(&sink).into_owned();
        // The loop body is five instructions, so the next pass is K = 13.
        assert!(text.contains("resolved (1, 13)"), "continue skips the breakpoint it stands on:\n{text}");

        drop(ex); // one VM per process: free the first session's VM before opening the second
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, &format!("stepi 8; break 0x{store:x}; reverse-continue"), &mut sink);
        let text = String::from_utf8_lossy(&sink).into_owned();
        assert!(text.contains("no earlier hit"), "…and so does reverse-continue:\n{text}");
        assert_eq!((ex.n, ex.k, ex.phase), (1, 8, Phase::Bp), "the cursor is where it was");

        // Both arrivals above start from `Exec::new`'s Bp, so they cannot tell an arrival from a
        // cursor left alone (review I1). From a WATCH park they can: the step must reset it.
        drop(ex);
        let buf0 = watchsweep_target(&trace) - 320; // buf[0]: written once, by the store at K = 8
        for (step, k) in [("stepi", 9u64), ("reverse-stepi", 7)] {
            let mut ex = Exec::new(&trace).unwrap();
            let mut sink = Vec::new();
            run_cmds(&mut ex, &format!("watch 0x{buf0:x}; continue"), &mut sink);
            assert_eq!((ex.n, ex.k, ex.phase), (1, 8, Phase::Watch), "parked on the store:\n{}",
                       String::from_utf8_lossy(&sink));
            run_cmds(&mut ex, step, &mut sink);
            assert_eq!((ex.n, ex.k, ex.phase), (1, k, Phase::Bp), "`{step}` off a watch park is an arrival");
        }
    }

    #[test] fn a_zero_count_step_is_not_an_arrival() {
        // Review I2: `stepi 0` and `reverse-stepi 0` leave (n, k) where it was, so they are not
        // arrivals (spec §3b: "arriving anywhere ELSE"). Resetting the phase would make the next
        // `continue` report the store the cursor is already on a second time.
        let trace = record_watchsweep("zerostep");
        let buf0 = watchsweep_target(&trace) - 320; // buf[0]: written once, by the store at K = 8
        for step in ["stepi 0", "reverse-stepi 0"] {
            let mut ex = Exec::new(&trace).unwrap();
            let mut sink = Vec::new();
            run_cmds(&mut ex, &format!("watch 0x{buf0:x}; continue; {step}; continue"), &mut sink);
            let text = String::from_utf8_lossy(&sink).into_owned();
            assert_eq!(text.matches("hit watch").count(), 1, "`{step}` re-armed the store:\n{text}");
            assert!(text.trim_end().ends_with("exited (code 0)"), "{text}");
        }
    }

    #[test] fn each_motion_returns_what_it_printed() {
        // M43 §3b: the Halt is the printed line's structured twin.
        let trace = record_watchsweep("halts");
        let t = watchsweep_target(&trace);
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        assert!(matches!(ex.cmd_reverse_stepi(1, &mut sink).unwrap(), Halt::AtStart));
        assert!(matches!(ex.cmd_stepi(3, &mut sink).unwrap(), Halt::Stepped));
        assert!(matches!(ex.cmd_reverse_continue(&mut sink).unwrap(), Halt::NoEarlierHit));
        ex.cmd_watch(t, 8, None, &mut sink).unwrap();
        assert!(matches!(ex.cmd_continue(&mut sink).unwrap(), Halt::Watch { watched } if watched == t));
        assert!(matches!(ex.cmd_continue(&mut sink).unwrap(), Halt::Watch { watched } if watched == t));
        assert!(matches!(ex.cmd_continue(&mut sink).unwrap(),
            Halt::Terminal(ref r) if r.outcome == retrace_core::Outcome::Exit { code: 0 }));
        assert!(matches!(ex.cmd_reverse_continue(&mut sink).unwrap(), Halt::Watch { .. }));
        let text = String::from_utf8_lossy(&sink).into_owned();
        assert_eq!(text.matches("hit watch").count(), 3, "{text}");
        assert!(text.contains("no earlier hit") && text.contains("at start of recording"), "{text}");
    }

    #[test] fn recover_leaves_a_usable_session_at_the_saved_cursor() {
        // M43 §3b, M41's owed item: a scan that diverges with breakpoints armed leaves the session
        // armed AND moved (t0 R2, debug.rs's scan `advance()?`). `recover` undoes both, because it
        // replaces the session with a fresh `reseek`, which is breakpoint-clean by construction.
        // What this pins is the observable half: the position is back, and the next motion works.
        let good = record_watchsweep("recover");
        let mut ev = retrace_trace::Reader::open(&good).unwrap();
        let i = ev.iter().rposition(|e| matches!(e, retrace_trace::Event::Syscall { num: 4, .. })).unwrap();
        if let retrace_trace::Event::Syscall { args, .. } = &mut ev[i] { args[2] += 1; }
        let bad = good.with_extension("tampered.bin");
        let mut w = retrace_trace::Writer::create(&bad).unwrap();
        for e in &ev { w.append(e).unwrap(); }
        drop(w);
        // In window 2 (exit's `svc`), which the scan never reaches: window 1's write diverges first.
        // Taken before `Exec::new`, whose session is this process's one VM from then on.
        let exit_svc = retrace_core::seek(&good, 2, 0).unwrap().pc() + 8;
        let mut ex = Exec::new(&bad).unwrap();
        let mut sink = Vec::new();
        let pc0 = ex.sess().pc();
        ex.cmd_break(exit_svc, &mut sink).unwrap();
        let at = ex.cursor();
        let err = ex.cmd_continue(&mut sink).unwrap_err();
        assert!(err.contains("diverged"), "{err}");
        assert_ne!(ex.sess().pc(), pc0, "the failed scan left its session moved");
        ex.recover(at).unwrap();
        // Cannot fail: a failed scan never assigns the cursor (t3 control C3b). The pc below carries it.
        assert_eq!(ex.cursor(), at);
        assert_eq!(ex.sess().pc(), pc0, "the session is back at the saved cursor");
        assert!(matches!(ex.cmd_stepi(1, &mut sink).unwrap(), Halt::Stepped));
        assert_eq!(ex.cursor(), (1, 1, Phase::Bp));
    }

    #[test] fn step_thread_steps_a_watched_store_and_reports_it_retired() {
        // M43 §3d: stepping onto a watched store reports it post-retire (WatchStepped), cursor at
        // (n, k + 1, Bp).
        let trace = record_watchsweep("stepthread");
        let buf0 = watchsweep_target(&trace) - 320;
        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, &format!("watch 0x{buf0:x}; stepi 8"), &mut sink);
        let h = ex.step_thread(0, &mut sink).unwrap();
        assert!(matches!(h, Halt::WatchStepped { watched } if watched == buf0), "{h:?}");
        assert_eq!(ex.cursor(), (1, 9, Phase::Bp));
    }

    // ---- M67: several recordings of one run in one command ----

    /// A second recording beside `trace`: the same file under another name, which is all `beside` needs to hold two recordings at once.
    fn copy_beside(trace: &Path) -> std::path::PathBuf {
        let copy = trace.with_extension("beside.bin");
        std::fs::copy(trace, &copy).unwrap();
        copy
    }

    /// A recording given up for another and taken back is where it was: the cursor, the thread and pc, and the stops that were armed,
    /// seen by what `continue` does from there, which is what a recording that was never given up does.
    #[test]
    fn a_released_recording_resumes_where_it_was() {
        let trace = record_watchsweep("released");
        let copy = copy_beside(&trace);
        let t = watchsweep_target(&trace);
        let script = |store: u64| format!("break 0x{store:x}; watch 0x{t:x}; goto 1 20");

        // What `continue` prints from the cursor, for a recording that was never released.
        let (store, expected) = {
            let mut ex = Exec::new(&trace).unwrap();
            let mut sink = Vec::new();
            run_cmds(&mut ex, "stepi 8", &mut sink);
            let store = ex.sess().pc();
            run_cmds(&mut ex, &script(store), &mut sink);
            let mut after = Vec::new();
            run_cmds(&mut ex, "continue", &mut after);
            (store, String::from_utf8(after).unwrap())
        };
        assert!(expected.contains("hit "), "the control stops on something: {expected}");

        let mut ex = Exec::new(&trace).unwrap();
        let mut sink = Vec::new();
        run_cmds(&mut ex, "stepi 8", &mut sink);
        run_cmds(&mut ex, &script(store), &mut sink);
        let (cursor, state) = (ex.cursor(), ex.state_fields());
        assert_eq!(cursor.0, 1);
        ex.release();
        assert!(ex.session.is_none(), "a released recording holds no VM");
        // The copy opens with the first one's VM gone, and moves.
        let mut other = ex.beside(&copy).unwrap();
        run_cmds(&mut other, "stepi 5; reverse-stepi 2; goto 1 3", &mut sink);
        assert_ne!(other.state_fields(), state, "the copy is somewhere else");
        other.release();
        ex.resume().unwrap();
        assert_eq!(ex.cursor(), cursor, "the same position and phase");
        assert_eq!(ex.state_fields(), state, "the same thread and pc");
        let mut after = Vec::new();
        run_cmds(&mut ex, "continue", &mut after);
        assert_eq!(String::from_utf8(after).unwrap(), expected, "the same stops are armed");
        // A recording whose session is live is already resumed, and one released twice is as released as once.
        ex.resume().unwrap();
        ex.release();
        ex.release();
        assert!(ex.session.is_none());
        let _ = std::fs::remove_file(&copy);
    }

    /// Two recordings are decoded once each however many debuggers are opened on them and however often each is moved: the second
    /// debugger on a recording starts its checkpoint cache from the run's decode.
    #[test]
    fn two_recordings_are_decoded_once_each() {
        let trace = record_watchsweep("decoded-once");
        let copy = copy_beside(&trace);
        let before = retrace_trace::decode_count();
        let mut sink = Vec::new();
        let mut a = Exec::new(&trace).unwrap();
        for k in [9, 2, 14] { run_cmds(&mut a, &format!("goto 1 {k}"), &mut sink); }
        a.release();
        let mut b = a.beside(&copy).unwrap();
        for k in [4, 1, 12] { run_cmds(&mut b, &format!("goto 1 {k}"), &mut sink); }
        b.release();
        a.resume().unwrap();
        for k in [6, 0, 10] { run_cmds(&mut a, &format!("goto 1 {k}"), &mut sink); }
        a.release();
        // The copy again: its own checkpoint cache, and no second read of it.
        let mut again = a.beside(&copy).unwrap();
        run_cmds(&mut again, "goto 1 7", &mut sink);
        assert_eq!(a.run.borrow().work(), (2, 0), "two recordings decoded, none indexed");
        assert!(Rc::ptr_eq(&a.run, &b.run) && Rc::ptr_eq(&a.run, &again.run), "one command, one record of the run");
        assert_eq!(retrace_trace::decode_count() - before, 2, "and the files were read twice in all");
        // Another spelling of a recording the command holds is the same recording.
        let dotted = trace.parent().unwrap().join(".").join(trace.file_name().unwrap());
        a.run.borrow_mut().decoded(&dotted).unwrap();
        assert_eq!(a.run.borrow().work().0, 2, "{dotted:?} is {trace:?}");
        let _ = std::fs::remove_file(&copy);
    }

    /// A debugger that cannot be opened says what it always said, and the run does not try the file again.
    #[test]
    fn a_recording_that_cannot_be_opened_is_not_opened_twice() {
        let trace = record_watchsweep("unopenable-base");
        let mut base = Exec::new(&trace).unwrap();
        base.release();
        let missing = trace.with_file_name("retrace-m67-not-here.bin");
        let first = base.beside(&missing).err().expect("no such recording");
        let second = base.beside(&missing).err().expect("still none");
        assert_eq!(first, second);
        assert!(first.starts_with("cannot open trace"), "{first}");
        assert_eq!(base.run.borrow().work(), (2, 0), "the base, and the missing one once");
    }

    /// The stream index of the recording a debugger holds is one replay for the command: the first ask releases the session for it and
    /// puts the cursor back, and the next asks answer from the run's record, without touching the session.
    #[test]
    fn the_stream_index_is_replayed_once_and_the_cursor_comes_back() {
        let trace = record_watchsweep("stream-index");
        let mut ex = Exec::new(&trace).unwrap();
        run_cmds(&mut ex, "goto 1 13", &mut Vec::new());
        let (cursor, state) = (ex.cursor(), ex.state_fields());
        assert!(!ex.run.borrow().has_index(&trace));
        let first = ex.stream_index().unwrap();
        assert!(ex.run.borrow().has_index(&trace));
        assert_eq!((ex.cursor(), ex.state_fields()), (cursor, state.clone()), "the session is back where it was");
        let second = ex.stream_index().unwrap();
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!((ex.cursor(), ex.state_fields()), (cursor, state));
        assert_eq!(ex.run.borrow().work(), (1, 1), "one decode and one replay");
    }

    /// A recording that does not replay gives the same failure to every ask, replays once, and leaves the cursor where it was.
    #[test]
    fn a_stream_index_that_fails_is_not_tried_again() {
        let good = record_watchsweep("stream-index-bad");
        let mut ev = retrace_trace::Reader::open(&good).unwrap();
        let i = ev.iter().rposition(|e| matches!(e, retrace_trace::Event::Syscall { num: 4, .. })).unwrap();
        if let retrace_trace::Event::Syscall { args, .. } = &mut ev[i] { args[2] += 1; }
        let bad = good.with_extension("tampered-index.bin");
        let mut w = retrace_trace::Writer::create(&bad).unwrap();
        for e in &ev { w.append(e).unwrap(); }
        drop(w);
        let mut ex = Exec::new(&bad).unwrap();
        run_cmds(&mut ex, "stepi 4", &mut Vec::new());
        let cursor = ex.cursor();
        let first = ex.stream_index().expect_err("the replay diverges");
        assert!(first.starts_with("the stream index's replay diverged at landmark"), "no path in front of it: {first}");
        assert_eq!(ex.cursor(), cursor, "the session is back after a pass that failed");
        assert_eq!(ex.stream_index().expect_err("held"), first);
        assert_eq!(ex.run.borrow().work(), (1, 1), "replayed once");
        run_cmds(&mut ex, "stepi 1", &mut Vec::new());
        assert_eq!(ex.cursor(), (1, 5, Phase::Bp), "and the session is usable");
    }

    /// A debugger opened beside one that still holds its VM would find the process's one VM taken. That is a bug in retrace, not an error
    /// of the user's command, so it is a panic (the banner and exit 70) that names the misuse, and it comes before anything is opened.
    #[test]
    fn a_recording_is_not_opened_beside_one_that_holds_the_vm() {
        let trace = record_watchsweep("holds-vm");
        let copy = copy_beside(&trace);
        let ex = Exec::new(&trace).unwrap();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ex.beside(&copy).map(|_| ())));
        let _ = std::fs::remove_file(&copy);
        let payload = caught.expect_err("a bug in retrace panics, it is not an error of the command");
        let said = payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string())).unwrap_or_default();
        assert!(said.contains("still holds its session"), "{said}");
    }

    // ---- M66 (D8): the words and the object for a byte another program sent ----

    fn conn_of(local_port: u16, peer_port: u16) -> retrace_trace::ConnAddrs {
        let sa = |p: u16| { let mut v = vec![16, 2, (p >> 8) as u8, p as u8, 127, 0, 0, 1]; v.resize(16, 0); v };
        retrace_trace::ConnAddrs { local: sa(local_port), peer: sa(peer_port) }
    }

    #[test]
    fn a_byte_from_another_program_is_told_with_its_connection_offset_and_recording() {
        use crate::peers::PeerLookup;
        let c = conn_of(5000, 50321);
        let said = |peer: Option<PeerLookup>| { let j = outside_json(7, Some(&c), 41, peer.as_ref()); (outside_line(&j), j.render()) };
        let (text, json) = said(Some(PeerLookup::Found("/d/t.bin.child-9.retrace".into())));
        assert_eq!(text, "it came from another program over 127.0.0.1:5000 <-> 127.0.0.1:50321, byte 41 of what it sent; its recording is /d/t.bin.child-9.retrace");
        assert_eq!(json, r#"{"outside":true,"fd":7,"conn":{"local":"127.0.0.1:5000","peer":"127.0.0.1:50321"},"offset":41,"recording":"/d/t.bin.child-9.retrace"}"#);
        let (text, json) = said(Some(PeerLookup::NotRecorded));
        assert_eq!(text, "it came from another program over 127.0.0.1:5000 <-> 127.0.0.1:50321, byte 41 of what it sent; that program was not recorded");
        assert!(json.ends_with(r#""offset":41,"recording":null}"#), "{json}");
        let (text, json) = said(Some(PeerLookup::Many(vec!["/d/a.retrace".into(), "/d/b.retrace".into()])));
        assert_eq!(text, "it came from another program over 127.0.0.1:5000 <-> 127.0.0.1:50321, byte 41 of what it sent; more than one recording holds that connection: /d/a.retrace, /d/b.retrace");
        assert!(json.ends_with(r#""recording":null,"candidates":["/d/a.retrace","/d/b.retrace"]}"#), "{json}");
    }

    /// A pipe a child holds has no connection: `conn` is null, there is no recording to look for, and the words are the older ones.
    #[test]
    fn a_byte_from_a_childs_pipe_names_no_connection() {
        let j = outside_json(4, None, 13, None);
        assert_eq!(j.render(), r#"{"outside":true,"fd":4,"conn":null,"offset":13,"recording":null}"#);
        assert_eq!(outside_line(&j), "it came from outside the program (fd 4)");
    }

    /// `explain` says it where it names the read as the last write of the value: one line under it, in `explain`'s own prefix.
    #[test]
    fn explain_names_the_other_program_under_the_read_that_took_the_byte() {
        use crate::peers::PeerLookup;
        let r = outside_json(7, Some(&conn_of(5000, 50321)), 2, Some(&PeerLookup::NotRecorded));
        let lw = J::Obj(vec![("found", J::Bool(true)), ("kind", J::Str("syscall".into())), ("thread", J::UInt(0)),
            ("syscall", J::Obj(vec![("number", J::UInt(3)), ("name", J::Str("read".into()))])), ("received", r)]);
        let mut out = Vec::new();
        print_writer(&mut out, &lw, "u8", (428, 0)).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, "retrace:   last write: syscall read on thread 0, (428, 0)\n\
            retrace:   it came from another program over 127.0.0.1:5000 <-> 127.0.0.1:50321, byte 2 of what it sent; that program was not recorded\n");
        // A read of a file keeps the one line.
        let plain = J::Obj(vec![("found", J::Bool(true)), ("kind", J::Str("syscall".into())), ("thread", J::UInt(0)),
            ("syscall", J::Obj(vec![("number", J::UInt(3)), ("name", J::Str("read".into()))]))]);
        let mut out = Vec::new();
        print_writer(&mut out, &plain, "u8", (428, 0)).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "retrace:   last write: syscall read on thread 0, (428, 0)\n");
    }
}
