//! The chase and `explain`: following the value a failed assert compared back to what wrote it, through copies and across the
//! connections to other programs, and printing what it found. A child of `debug`, because it works on an `Exec`'s own cursor, session
//! and symbols, which are `debug`'s private.

use super::*;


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

/// `j`, an object, without its field `key`.
fn without(j: &J, key: &str) -> J {
    match j { J::Obj(v) => J::Obj(v.iter().filter(|(k, _)| *k != key).cloned().collect()), other => other.clone() }
}

const EXPLAIN_PANIC_CAP: usize = 3;
/// The most caller frames `explain` prints under a store.
const EXPLAIN_CALLERS: usize = 3;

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
pub(super) fn other_threads_line<W: Write>(out: &mut W, k: usize, trace: &str) -> Result<(), String> {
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
pub(super) fn child_list<W: Write>(out: &mut W, cs: &[&crate::childsum::Child], trace: &str) -> Result<(), String> {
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
pub(super) fn print_writer<W: Write>(out: &mut W, lw: &J, ty: &str, (sn, sk): (u64, u64)) -> Result<(), String> {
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
