//! The chase and `explain`: following the value a failed assert compared back to what wrote it, through copies and across the
//! connections to other programs, and printing what it found. A child of `debug`, because it works on an `Exec`'s own cursor, session
//! and symbols, which are `debug`'s private.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[path = "compute.rs"]
mod compute;
pub(crate) use compute::Named;
use compute::{Followed, Point, Turn};

#[path = "held.rs"]
mod held;
use held::{Kept, MAY_NOT_BE};
#[path = "writer.rs"]
mod writer;
use writer::{first_of, of_the_low, part_of, rest_of, IN_PARTS, NOT_COVERED};
use crate::check::{self, Number};
use crate::explain::{at_or_near, is_near, Spot};
use crate::shape::What;

/// How many instructions back `explain` follows a value before it gives up on the window.
const CHASE_WINDOW: u64 = 8192;
/// How many copies of a value `explain` follows.
const CHASE_HOPS: usize = 64;

/// What `explain` made of a left operand that may be a string.
enum StrOp {
    /// Not a string.
    No,
    /// A string whose bytes could not be followed, and why.
    Missed(String),
    /// A string whose bytes are not at the operand's address, and the note saying so.
    Lost(String),
    /// A string of `len` bytes at `p`; byte `i`, `byte`, is the first that differs from the right side, and `followed` is what the chase of it knows.
    Found { p: u64, len: usize, i: usize, byte: u8, equal: bool, followed: Box<Followed> },
}

/// Where `explain`'s chase of a value ended.
pub(crate) enum Chase {
    /// Read from `address`, whose last writer is `last_write`.
    Origin(Origin),
    /// Computed by the instruction at this position, for the store the chase started from, which is `point`. No `by` where nothing says whether that computed it or
    /// only took it from beside another.
    Computed { pos: (u64, u64), by: Option<Computed>, point: Point },
    /// The chase could not start or go on, and why.
    Stuck(String),
    /// A search the chase relies on failed: retrace's own error, which `explain` returns.
    Bug(String),
}

/// The instruction that computed a value: `at`, its function, file and line as the debug info has them, whether that line is one to go by (`has_line`), and whether it is one
/// of optimised code.
pub(crate) struct Computed { at: J, lined: bool, near: bool }

impl Computed {
    /// Where it is, as far as that is known: `at`, whose file and line are null when they are not to go by.
    fn known(&self) -> J {
        match &self.at {
            J::Obj(v) if !self.lined => J::Obj(v.iter().map(|(k, x)| (*k, if *k == "function" { x.clone() } else { J::Null })).collect()),
            at if self.near => with_near(at.clone()),
            at => at.clone(),
        }
    }
}

/// `place` with `near`, which says that its line is one of optimised code (`explain::is_near`).
fn with_near(place: J) -> J {
    if crate::explain::frame_loc(&place).is_none() { return place; }
    match place { J::Obj(v) => J::Obj(overlay(v, vec![("near", J::Bool(true))])), place => place }
}

/// `via` are the connections the chase crossed to get here, oldest first: each the hop's `address`, its `load` and its
/// `last_write` as the `received` report (without the nested search, which `last_write` carries on).
/// `copies` are the program's own copies the chase went through (`explain::own_copy`), in walk order, each with how many
/// of `via`'s crossings came before it.
/// `point` is where the copies ended, when that was at something the chase can go on from in the same recording: a value that was computed, or
/// memory that nothing wrote.
/// `seen` is where the value lay in memory on the way, in the order the chase came to it, which is the last first.
/// `less`: how much of the value `last_write` and `point` are of, where that is not all of it.
pub(crate) struct Origin {
    address: u64, load: J, last_write: J, stopped: Option<String>, via: Vec<J>, copies: Vec<(usize, J)>, point: Option<Point>, seen: Vec<Seen>, less: Option<Less>,
}

/// How a leg ended with fewer bytes of the value than it started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Less {
    /// The number was whole in this many of them before a step widened it, or what lies above them is another's.
    Whole(u64),
    /// Only the first was followed on: they were not sent together.
    First,
}

/// The value was at `addr` when the step at `(n, k)` read it there; `block` is from where to where that step's function was copying, when it was one that
/// copies a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seen { n: usize, k: u64, addr: u64, block: Option<(u64, u64)> }

impl Origin {
    /// A chase that ended where it started, at `last_write`, the last write to `address`.
    fn at(address: u64, last_write: J) -> Origin {
        Origin { address, load: J::Null, last_write, stopped: None, via: vec![], copies: vec![], point: None, seen: vec![], less: None }
    }

    /// Whether the chase can go on from here, into another recording or through what computed the value. It never can where the leg has `stopped`, which was at
    /// a store that could not be followed.
    fn goes_on(&self) -> bool { crossing_of(&self.last_write).is_some() || self.point.is_some() }
}

/// The most times one `explain` goes from one program's recording into another's.
pub(crate) const CROSSINGS_MAX: usize = 8;

/// The recordings a chase has entered. `None` at the top is the recording the user opened. A process holds one VM, so one recording is
/// live at a time: `enter` lets go of where the chase is before it opens or resumes another, and `home` puts the opened one back at the
/// cursor it had when the visit began, however the chase ended and wherever it moved the opened recording on the way.
pub(crate) struct Visit<'e> { root: &'e mut Exec, others: BTreeMap<PathBuf, Exec>, at: Option<PathBuf>, began: (usize, u64, Phase) }

impl<'e> Visit<'e> {
    pub(crate) fn new(root: &'e mut Exec) -> Self { let began = root.cursor(); Visit { root, others: BTreeMap::new(), at: None, began } }

    /// The debugger of the recording the chase is in.
    pub(crate) fn here(&mut self) -> &mut Exec {
        match &self.at { None => &mut *self.root, Some(key) => self.others.get_mut(key).expect("a recording the chase entered") }
    }

    /// Give up where the chase is: its session, and the checkpoints of its windows, which it does not come back to.
    fn leave(&mut self) {
        let here = self.here();
        here.pins.clear();
        here.release();
    }

    /// Release where the chase is and go to `recording`, opened once: a recording the chase has been in before is resumed where it was left.
    /// The opened recording is its own: a crossing back into it goes on in the debugger the user's command holds.
    pub(crate) fn enter(&mut self, recording: &Path) -> Result<(), String> {
        let key = crate::recordings::key_of(recording);
        self.leave();
        if key == crate::recordings::key_of(&self.root.trace) {
            self.at = None;
            return self.root.resume();
        }
        // The opened recording holds no session now (it was released the first time the chase left it), so the process's VM is free.
        match self.others.get_mut(&key) {
            Some(held) => held.resume()?,
            None => { let other = self.root.beside(recording)?; self.others.insert(key.clone(), other); }
        }
        self.at = Some(key);
        Ok(())
    }

    /// Release where the chase is and put the opened recording back at the cursor it had when the visit began. A chase that came back into it
    /// ran on its own debugger, which moved it, so the cursor it holds now is the last leg's and not the one to resume.
    pub(crate) fn home(mut self) -> Result<(), String> {
        self.leave();
        self.root.recover(self.began)
    }
}

/// What the chase found after its first leg, when that ended at bytes another recorded program sent, at a value that was computed, or at a number or a
/// table in the code.
#[derive(Default)]
pub(crate) struct Went {
    /// The legs after the first, in order. A leg is one run of the copy chase inside one recording, and how it ended. The first is in the recording the
    /// user opened and is what the chase of the operand returns; each after it starts at the store that filled the buffer another program sent, or at that
    /// program's read of what a third one sent, or at the last write to what a computed value was made of.
    pub legs: Vec<Origin>,
    /// The crossings and what the chase found of computed values, in the order it met them, as `origin.steps` shows them.
    pub steps: Vec<J>,
    /// Why the chase did not go on, when it did not, and the place that names, when it names one.
    pub stopped: Option<String>,
    pub stopped_at: Option<J>,
    /// Where the last answer is: the recording and the position.
    pub ask: Option<(Rc<Path>, (u64, u64))>,
    /// The thread of the last answer.
    thread: Option<u32>,
    /// How to get the lines of the program the last answer is in, when it has none there.
    missing: Option<String>,
    crossings: usize,
    computed: usize,
    /// The times the value came from one place that held it already, which no step says.
    quiet: usize,
    /// The steps that took the value out of a word, whole bytes of it, until it is known whether the word is named.
    taken: Vec<compute::Taken>,
    /// The step that cut it out of a word that was read from memory, until it is known whether that was written as one number.
    wider: Option<compute::Taken>,
    /// The same, where a sum in 4 bytes left that word, or a register that was only saved had it: what a sum leaves above the value can be no number of the program's.
    held: Option<compute::Taken>,
    /// One that a mask was proven to have made, and that a store had apart: what says it again says it with that line.
    masked: Option<compute::Taken>,
    /// The last number that was said to be a part of a word: it, the word, and the bit of the word that it starts at.
    named: Option<(String, String, u32)>,
    /// Whether that word is known to have been a number of the program's (`compute::Taken::is_known`).
    known: bool,
}

impl Went {
    fn is_empty(&self) -> bool { self.steps.is_empty() && self.legs.is_empty() && self.stopped.is_none() }

    /// The command that opens the recording the last answer is in, at that answer.
    fn ask(&self) -> Option<String> { self.ask.as_ref().map(|(recording, at)| ask_in(&recording.display().to_string(), at.0, at.1)) }

    /// One more leg, in `recording`, which started from the read at `from`: the answer is its last write, or its last copy, or where it started.
    fn on(&mut self, recording: Rc<Path>, leg: Origin, from: (u64, u64)) {
        let at = answer_of(&leg);
        self.thread = at.and_then(|at| std::iter::once(&leg.last_write).chain(leg.copies.iter().map(|(_, c)| c)).find(|j| position_of(j) == Some(at)).and_then(thread_of));
        self.ask = Some((recording, at.unwrap_or(from)));
        self.stopped = leg.stopped.clone();
        self.legs.push(leg);
    }

    /// The stores whose lines the legs' `last write:` lines printed.
    fn said_by(&self, said: &mut Vec<StoreKey>) {
        for leg in self.legs.iter().filter(|l| get_of(&l.last_write, "found") == Some(&J::Bool(true))) { said_by(&leg.last_write, said); }
    }

    /// The chase ends here for a reason of its own, not a leg's: the line `explain` prints for every stop.
    fn stop<W: Write>(&mut self, why: String, out: &mut W) -> Result<(), String> {
        // As `Exec::stop`: nobody looked to the end.
        let why = if crate::slice::gone_back() { TOO_MANY.into() } else { why };
        line(out, format_args!("retrace:   could not follow it further: {why}"))?;
        self.stopped = Some(why);
        Ok(())
    }
}

/// A last write that is a read of bytes another recorded program sent, when that program's send was found.
struct Crossing { recording: PathBuf, conn: J, offset: J, sent: J, source: u64, send_at: (u64, u64) }

fn thread_of(j: &J) -> Option<u32> { crate::explain::get_u64(j, "thread").map(|t| t as u32) }

/// `j`'s `position` as `(landmark, step)`.
fn position_of(j: &J) -> Option<(u64, u64)> {
    match get_of(j, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => Some((n, k)), _ => None }, _ => None }
}

/// What retrace owes a position for and does not have is a bug in retrace: the chase says so and stops, and does not make one up.
fn bug(what: impl std::fmt::Display) -> String { format!("{what}: this is a bug in retrace") }

/// `j`'s position, which it must have.
fn need_position(j: &J, what: &str) -> Result<(u64, u64), String> { position_of(j).ok_or_else(|| bug(format_args!("{what} has no position"))) }

fn address_of(j: &J, key: &str) -> Option<u64> {
    crate::explain::get_str(j, key).and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
}

/// Whether the `size` bytes that `sent` sent are followed as one: only the first is where they are not one run of one send, or lay where no watchpoint can hold
/// them all. Three bytes, and five to seven, no watchpoint holds anywhere: they are what a number has of a word, and are looked for in pieces.
fn sent_together(sent: &J, size: u64) -> bool {
    let fits = |at| matches!(size, 3 | 5..=7) || check_watch_len(size).is_ok() && check_watch_align(at, size).is_ok();
    get_of(sent, "whole") != Some(&J::Bool(false)) && address_of(sent, "source_address").is_none_or(fits)
}

/// That only the first of the bytes that `sent` sent is followed, `of` of them where it is known how many the value has. Nothing where all of them are.
fn follows_the_first(sent: &J, of: Option<u64>) -> Option<String> {
    let whole = get_of(sent, "whole") != Some(&J::Bool(false));
    match of {
        Some(n) if whole => Some(format!("following the first byte of the {n}")),
        Some(n) => Some(format!("the {n} bytes came from more than one send; following the first byte")),
        None => (!whole).then(|| "the bytes came from more than one send; following the first byte".into()),
    }
}

fn crossing_of(lw: &J) -> Option<Crossing> {
    use crate::explain::get_str;
    if get_str(lw, "kind") != Some("syscall") { return None; }
    let r = get_of(lw, "received").filter(|r| get_of(r, "outside") == Some(&J::Bool(true)))?;
    let sent = get_of(lw, "sent")?;
    Some(Crossing {
        recording: PathBuf::from(get_str(sent, "recording")?),
        conn: get_of(r, "conn").cloned().unwrap_or(J::Null),
        offset: get_of(r, "offset").cloned().unwrap_or(J::Null),
        source: address_of(sent, "source_address")?,
        send_at: position_of(sent)?,
        sent: sent.clone(),
    })
}

/// `j`, an object, with `recording` in it, so that a position in it says which recording it is in.
fn tagged(j: &J, recording: &Path) -> J {
    match j {
        J::Obj(v) if !v.iter().any(|(k, _)| *k == "recording") => {
            let mut v = v.clone();
            v.push(("recording", J::Str(recording.to_string_lossy().into_owned())));
            J::Obj(v)
        }
        other => other.clone(),
    }
}

/// The earliest position in a leg's recording that the leg reached: its last write when one was found, its copies and the crossings inside it, and the
/// load of memory that nothing wrote.
fn earliest(o: &Origin) -> Option<(u64, u64)> {
    let lw = if get_of(&o.last_write, "found") == Some(&J::Bool(true)) { position_of(&o.last_write) } else { None };
    lw.into_iter()
        .chain(o.copies.iter().filter_map(|(_, c)| position_of(c)))
        .chain(o.via.iter().filter_map(|v| get_of(v, "last_write").and_then(position_of)))
        .chain(o.point.filter(|p| p.read).map(|p| (p.n as u64, p.k)))
        .min()
}

/// `retrace debug` command that opens `recording` at `(n, k)` with its backtrace.
fn ask_in(recording: &str, n: u64, k: u64) -> String { format!("retrace debug {recording} --script 'goto {n} {k}; bt'") }

/// Where a byte that was received lay when the program sent it, by the report of the read.
fn sent_from(received: &J) -> Option<Seen> {
    let sent = get_of(received, "sent")?;
    let ((n, k), addr) = position_of(sent).zip(address_of(sent, "source_address"))?;
    Some(Seen { n: n as usize, k, addr, block: None })
}

/// The line of the program that made a send, `FILE:LINE`, when it has one: its own code and not the runtime's or a dependency's.
fn program_line(sent: &J) -> Option<String> {
    use crate::explain::{get_str, get_u64, is_own_frame};
    let (file, line) = (get_str(sent, "file")?, get_u64(sent, "line")?);
    (is_own_frame(sent) && !file.contains("/rustc/") && !file.contains("/rustlib/")).then(|| format!("{file}:{line}"))
}

/// Under the first line of an `explain` that is `near` and not `at`: what that says. `said`: whether an earlier one had it.
pub(super) fn say_near<W: Write>(out: &mut W, near: bool, said: &Cell<bool>) -> Result<(), String> {
    if !near || said.replace(true) { return Ok(()); }
    line(out, format_args!("retrace:   near: this code is optimised, so the line can be a neighbouring statement's, or the call of a function that was inlined"))
}

fn print_copy<W: Write>(out: &mut W, c: &J, near: &Cell<bool>) -> Result<(), String> {
    let th = crate::explain::get_u64(c, "thread").unwrap_or(0);
    let (cn, ck) = position_of(c).unwrap_or((0, 0));
    line(out, format_args!("retrace:   copied by {} on thread {th}, ({cn}, {ck})", loc_text(c)))?;
    print_shared(out, c)?;
    say_near(out, is_near(c), near)
}

/// Under the line of the store `lw`: that it may be the neighbour's, where the store wrote more than was asked about.
fn print_shared<W: Write>(out: &mut W, lw: &J) -> Result<(), String> {
    use crate::explain::{get, get_str, get_u64};
    match get(lw, "store").and_then(|s| get_str(s, "address").zip(get_u64(s, "size"))) {
        Some((at, size)) => line(out, format_args!("retrace:     {}", super::neighbours_text(size, at))),
        None => Ok(()),
    }
}

/// The copies a leg after the first shows: the program's own, from where the leg started back, without the leg's own writer, which is the
/// `last write:` line.
fn leg_copies(o: &Origin) -> Vec<(usize, J)> {
    let last_pos = position_of(&o.last_write);
    let found = get_of(&o.last_write, "found") == Some(&J::Bool(true));
    whose_lines(o.copies.iter().filter(|(_, c)| !(found && position_of(c) == last_pos)).cloned().collect(), &o.last_write)
}

/// `copies`, of which only the one that wrote what was read where nothing had written (`last_write`) says that its line may be the neighbour's. An optimised build
/// makes one such store of the assignments of several of the code's numbers, and its line is `near`. Any other store of more than is followed copied a struct, and has the line
/// that did.
fn whose_lines(copies: Vec<(usize, J)>, last_write: &J) -> Vec<(usize, J)> {
    let of_the_codes = (get_of(last_write, "found") == Some(&J::Bool(false))).then(|| copies.len().saturating_sub(1));
    let marked = |c: J| if get_of(&c, "line_shared").is_some() { with_near(c) } else { c };
    copies.into_iter().enumerate().map(|(i, (n, c))| (n, if of_the_codes == Some(i) { marked(c) } else { without(&without(&c, "store"), "line_shared") })).collect()
}

/// A leg after the first, as text: the copies the program's own code made and the connections inside the recording, in the order the chase
/// met them, then the writer where it ended.
fn print_later_leg<W: Write>(out: &mut W, o: &Origin, ty: &str, near: &Cell<bool>) -> Result<(), String> {
    let found = get_of(&o.last_write, "found") == Some(&J::Bool(true));
    let last_pos = if found { Some(need_position(&o.last_write, "the last write of a leg")?) } else { None };
    let copies = leg_copies(o);
    for (_, c) in &copies { need_position(c, "a copy in a leg")?; }
    for j in 0..=o.via.len() {
        for (_, c) in copies.iter().filter(|(b, _)| *b == j) { print_copy(out, c, near)?; }
        if let Some(r) = o.via.get(j).and_then(|v| get_of(v, "last_write")) { print_received(out, r)?; }
    }
    if found {
        print_writer(out, &o.last_write, ty, last_pos.expect("a found last write has its position, checked above"), near)?;
    } else {
        line(out, format_args!("retrace:   no earlier write to it: it holds what it held when the program started"))?;
    }
    if let Some(why) = o.stopped.as_ref().filter(|why| says_why(why, &o.last_write)) {
        line(out, format_args!("retrace:   could not follow it further: {why}"))?;
    }
    Ok(())
}

/// Where the answer of a leg is: its last write when one was found, else its last copy.
fn answer_of(o: &Origin) -> Option<(u64, u64)> {
    let found = get_of(&o.last_write, "found") == Some(&J::Bool(true));
    if found { position_of(&o.last_write) } else { leg_copies(o).last().and_then(|(_, c)| position_of(c)) }
}

/// `origin` in the JSON: what the chase found in the recording the user opened (`first` with its `copies`, which the text printed), and the legs
/// after it: the last write is the last leg's, the copies and the connections are every leg's in the order the chase met them, and `steps` are
/// the crossings and what was found of computed values.
fn origin_json(at: J, first: Origin, copies: Vec<(usize, J)>, went: Option<Went>) -> J {
    let (mut last_write, mut via, mut stopped, mut stopped_at) = (first.last_write.clone(), first.via, first.stopped, None);
    let mut all: Vec<J> = copies.into_iter().map(|(_, c)| c).collect();
    if let Some(w) = &went {
        for l in &w.legs {
            last_write = l.last_write.clone();
            via.extend(l.via.iter().cloned());
            all.extend(leg_copies(l).into_iter().map(|(_, c)| c));
        }
        (stopped, stopped_at) = (w.stopped.clone(), w.stopped_at.clone());
    }
    let mut origin = vec![("address", at), ("load", first.load), ("last_write", last_write)];
    if !via.is_empty() { origin.push(("via", J::Arr(via))); }
    if !all.is_empty() { origin.push(("copies", J::Arr(all))); }
    if let Some(w) = went.filter(|w| !w.steps.is_empty()) { origin.push(("steps", J::Arr(w.steps))); }
    if let Some(why) = stopped { origin.push(("stopped", J::Str(why))); }
    if let Some(at) = stopped_at { origin.push(("stopped_at", at)); }
    J::Obj(origin)
}

/// The chase goes on from where `first`, its leg in the recording the user opened, ended with the value `followed`: in the other program's recording when
/// that was at bytes the program sent, and through what computed the value when that was at arithmetic, and so on from there, as often as each leg ends at
/// one or the other. Each crossing, each computed value and each leg is printed as it is found. `asked` is the position of the assert, whose operand the
/// first leg started from. The opened recording is back at the cursor it had when this returns, whatever happened.
fn go_on<W: Write>(root: &mut Exec, asked: (usize, u64), first: &Origin, followed: Followed, out: &mut W) -> Result<Went, String> {
    // The line that wrote the value is out, and was found without them. A chase before this one can have used them up: that says nothing of this one.
    let budget = root.budget.clone();
    let back = budget.borrow().back.max(BACK_LEAST.min(explain_back()));
    crate::slice::may_go_back(back);
    compute::none_in_doubt();
    let mut visit = Visit::new(root);
    let went = follow(&mut visit, asked, first, followed, out).and_then(|mut w| {
        if let Some((recording, at)) = w.ask.clone() {
            visit.enter(&recording)?;
            w.missing = visit.here().missing_lines_at(at, w.thread)?;
        }
        Ok(w)
    });
    let home = visit.home();
    budget.borrow_mut().back = crate::slice::may_go_back(u64::MAX);
    // A debugger that could not be put back is reported before what the chase found: nothing after it can be trusted.
    match (went, home) { (_, Err(e)) | (Err(e), _) => Err(e), (Ok(w), Ok(())) => Ok(w) }
}

fn follow<W: Write>(visit: &mut Visit, asked: (usize, u64), first: &Origin, mut followed: Followed, out: &mut W) -> Result<Went, String> {
    let mut went = Went::default();
    // The read or the point the chase goes on from, and the recording that is in: the end of the leg before, which is in the opened recording for
    // the first leg and in `leg_in` after a crossing.
    let (mut lw, mut point, mut seen) = (first.last_write.clone(), first.point, first.seen.clone());
    let mut leg_in: Option<PathBuf> = None;
    // Nothing makes a sign of a number's digits. The first leg followed it, as the text says; from here the number is followed, by its first digit.
    if let Some((addr, digit)) = followed.sign {
        followed = followed.after_sign(digit);
        let here = visit.here();
        let beside = match here.written_before(asked.0, asked.1, addr, 1) {
            Ok(beside) => beside,
            Err(e) if e.starts_with(TOO_FAR) => { went.stop(e, out)?; return Ok(went); }
            Err(e) => return Err(e),
        };
        if let Err(why) = here.holds(&beside, followed.bytes()) { went.stop(why, out)?; return Ok(went); }
        let leg = here.leg(beside, addr, followed.bytes())?;
        // The leg is not printed, so where it stopped nothing else would say so, and the sign before it was followed to its last write.
        if let Some(why) = leg.stopped.filter(|why| says_why(why, &leg.last_write)) {
            let why = if why.starts_with(TOO_FAR) { why } else { format!("the digit {:?} after the sign was followed, and {why}", digit as char) };
            went.stop(why, out)?;
            return Ok(went);
        }
        (lw, point, seen) = (leg.last_write, leg.point, leg.seen);
    }
    // The earliest position the chase has reached in each recording. A value moves backwards in time, so a recording it comes back to is
    // met earlier than it was left; if not, the crossing is wrong, and that is retrace's bug.
    let mut reached: BTreeMap<PathBuf, (u64, u64)> = BTreeMap::new();
    let first_at = match earliest(first) { Some(at) => at, None => need_position(&first.last_write, "the read of the first leg")? };
    reached.insert(crate::recordings::key_of(&visit.root.trace), first_at);
    loop {
        // The leg, and the read of the address it started from, for one that found nothing to say where it is.
        let (mut origin, from, addr) = if let Some(x) = crossing_of(&lw) {
            let read_in = leg_in.as_deref().filter(|r| crate::recordings::key_of(r) != crate::recordings::key_of(&visit.root.trace));
            let Some(origin) = cross(visit, &x, read_of(&lw, read_in)?, &lw, &reached, &mut followed, &mut went, out)? else { return Ok(went) };
            leg_in = Some(x.recording.clone());
            (origin, x.send_at, x.source)
        } else if let Some(p) = point {
            let here = visit.here();
            let Turn::On { n, k, addr, size } = here.compute(p, &seen, &mut followed, &mut went, out)? else { return Ok(went) };
            match here.wrote(n, k, addr, size, &mut followed) {
                Ok(found) => {
                    let mut leg = here.leg(found, addr, followed.bytes())?;
                    let size = leg.point.map_or(followed.size(), |p| p.size);
                    let under = if followed.is_some_bits() { here.bits_under(&leg.last_write, leg.address, size)? } else { None };
                    leg.last_write = followed.written(leg.last_write, under);
                    // The bytes in their other order are no number, which could be followed on.
                    if followed.is_round() { leg.point = None; }
                    // The one that waited knows the line that took it.
                    let wider = match (went.wider.take(), went.held.take()) { (Some(wider), Some(held)) if held.says(wider.named()) => Some(held), (wider, _) => wider };
                    // Where the step is known that took it, that one is named.
                    if wider.as_ref().is_some_and(|wider| went.taken.iter().any(|taken| wider.says(taken.named()))) { went.taken.clear(); }
                    if let (Some(place), Some(stored)) = (went.taken.last().map(compute::Taken::place), leg.point) {
                        if here.part_of_more(stored, Point { n, k, addr, size, read: true, ..p }, place)? {
                            match here.wrote_as_one(stored, 8 * followed.size() as u32, (n, k, addr))? {
                                compute::Wrote::Unsure => went.held = went.taken.pop(),
                                compute::Wrote::Longer(v) => { went.taken = std::mem::take(&mut went.taken).into_iter().filter_map(|taken| taken.not_of(v)).collect(); went.say_taken(out)?; }
                                compute::Wrote::One(v) => { went.taken = std::mem::take(&mut went.taken).into_iter().filter_map(|taken| taken.of_one(v)).collect(); went.say_taken(out)?; }
                                compute::Wrote::Apart => went.say_taken(out)?,
                                compute::Wrote::Short => went.taken.clear(),
                            }
                        }
                    }
                    // The word is no number, and the line that took the value out of it made the value all the same.
                    let took = std::mem::take(&mut went.taken).pop().filter(|_| wider.is_none()).and_then(compute::Taken::of_a_cut);
                    if let Some(taken) = took { went.say_line(taken, out)?; }
                    let mut longer = wider.as_ref().filter(|wider| !wider.is_known() && !went.named.as_ref().is_some_and(|named| wider.says(named))).map(|wider| wider.named().clone());
                    if let Some(wider) = wider.filter(|wider| !went.named.as_ref().is_some_and(|named| wider.says(named))) {
                        match leg.point.map_or(Ok(compute::Wrote::Apart), |p| here.wrote_as_one(p, 8 * followed.size() as u32, (n, k, addr)))? {
                            compute::Wrote::Apart | compute::Wrote::Short if wider.is_masked() => went.masked = Some(wider),
                            // Its line is that of a cut, whatever the rest is.
                            compute::Wrote::Apart | compute::Wrote::Short => {
                                went.masked = None;
                                if let Some(wider) = wider.of_a_cut() {
                                    // The value was a number by itself in that store: what made it is still followed.
                                    longer = None;
                                    went.taken.push(wider);
                                    went.say_taken(out)?;
                                }
                            }
                            compute::Wrote::Unsure => went.held = went.held.take().or(Some(wider)),
                            compute::Wrote::Longer(v) => if let Some(wider) = wider.not_of(v).map_or(Ok(None), |wider| here.as_read((n, k), addr, &followed, v, wider))? {
                                here.keep_wider((n, k), addr, &followed, &wider);
                                went.taken.push(wider);
                                went.say_taken(out)?;
                            },
                            compute::Wrote::One(v) => if let Some(wider) = wider.of_one(v).map_or(Ok(None), |wider| here.as_read((n, k), addr, &followed, v, wider))? {
                                here.keep_wider((n, k), addr, &followed, &wider);
                                went.taken.push(wider);
                                went.say_taken(out)?;
                            }
                        }
                    }
                    // Nothing is known of the longer value that it was said to be a part of, so the line that calculated that isn't said to have made this.
                    if let Some((part, ..)) = longer.filter(|longer| went.named.as_ref() == Some(longer)) {
                        if let Some(p) = leg.point { here.say_the_line_before(p, &followed, &mut went, out)?; }
                        went.stop(format!("{part} may have been a number of its own in {}", crate::made::LONGER), out)?;
                        return Ok(went);
                    }
                    (leg, (n as u64, k), addr)
                }
                Err(why) => { went.stop(why, out)?; return Ok(went); }
            }
        } else { return Ok(went) };
        followed.only(origin.less);
        // Every position this leg holds is in the recording the chase is in, which the objects say once it has left the opened one.
        let rec: Rc<Path> = leg_in.as_deref().map_or_else(|| visit.root.trace.clone(), Rc::from);
        if leg_in.is_some() { o_tag(&mut origin, &rec); }
        print_later_leg(out, &origin, &followed.ty, &visit.root.near)?;
        reached.insert(crate::recordings::key_of(&rec), earliest(&origin).unwrap_or(from));
        (lw, point, seen) = (origin.last_write.clone(), origin.point, origin.seen.clone());
        seen.insert(0, Seen { n: from.0 as usize, k: from.1, addr, block: None });
        went.on(rec, origin, from);
    }
}

/// Cross at `lw`, a read of what another recorded program sent: say what sent it, go into that program's recording, and return the leg that starts at
/// its last write to the bytes it sent. `None` when the chase stops here instead, and `went` says why.
#[allow(clippy::too_many_arguments)]
fn cross<W: Write>(visit: &mut Visit, x: &Crossing, read: J, lw: &J, reached: &BTreeMap<PathBuf, (u64, u64)>, followed: &mut Followed, went: &mut Went, out: &mut W)
    -> Result<Option<Origin>, String> {
    use crate::explain::get_str;
    if went.crossings >= CROSSINGS_MAX {
        went.stop(format!("it crossed from one program to another more than {CROSSINGS_MAX} times"), out)?;
        return Ok(None);
    }
    // The bytes were there to be sent, or it is not where they came from.
    let entered = visit.enter(&x.recording);
    if let (Ok(()), Some(sl)) = (&entered, get_of(lw, "sender_last_write")) {
        if let Err(why) = visit.here().held_at_send(&x.sent, sl, followed.bytes()) { went.stop(why, out)?; return Ok(None); }
    }
    let (mut held, mut less) = (followed.bytes(), None);
    let asked = match entered {
        Ok(()) => visit.here().across_send(lw.clone(), &mut held, &mut less),
        Err(_) if !sent_together(&x.sent, held.bytes.len() as u64) => Ok((first_of(lw.clone(), &mut held, &mut less), None)),
        Err(_) => Ok((lw.clone(), None)),
    };
    followed.only(less);
    let call = get_of(&x.sent, "syscall");
    let name = call.and_then(|s| get_str(s, "name")).unwrap_or("a send");
    let num = call.and_then(|s| crate::explain::get_u64(s, "number")).map_or(String::new(), |n| format!(" ({n})"));
    let thread = crate::explain::get_u64(&x.sent, "thread").unwrap_or(0);
    let mut text = format!("in that recording: sent by {name}{num} on thread {thread}, ({}, {})", x.send_at.0, x.send_at.1);
    if let Some(at) = program_line(&x.sent) { text += &format!(" at {at}"); }
    line(out, format_args!("retrace:   {text}"))?;
    let first = asked.as_ref().ok().and_then(|(lw, _)| crate::explain::get_u64(lw, "first_byte_of"));
    if let Some(first) = first.and_then(|size| follows_the_first(&x.sent, Some(size))) { line(out, format_args!("retrace:     {first}"))?; }
    went.crossings += 1;
    let mut step = vec![
        ("kind", J::Str("crossing".into())),
        ("read", read),
        ("recording", J::Str(x.recording.to_string_lossy().into_owned())),
        ("connection", x.conn.clone()),
        ("offset", x.offset.clone()),
        ("sent", x.sent.clone()),
    ];
    step.extend(first.map(|size| ("first_byte_of", J::UInt(size))));
    went.steps.push(J::Obj(step));
    let (lw, parts) = match asked { Ok(asked) => asked, Err(why) => { went.stop(why, out)?; return Ok(None); } };
    let Some(sl) = get_of(&lw, "sender_last_write").cloned().filter(|s| *s != J::Null) else {
        went.stop("the other program's last write to the bytes it sent is not known".into(), out)?;
        return Ok(None);
    };
    let stores = get_of(&sl, "found") == Some(&J::Bool(true)) && get_str(&sl, "kind") == Some("store");
    // The sender's own last write is itself a read of bytes a third program sent: the answer the send's search gave is the nested one, which
    // names that recording and goes no further, so the search is made again here, where it crosses.
    let relay = get_of(&sl, "found") == Some(&J::Bool(true)) && get_str(&sl, "kind") == Some("syscall")
        && get_of(&sl, "received").is_some_and(|r| get_of(r, "outside") == Some(&J::Bool(true)));
    let start = if stores { need_position(&sl, "the other program's store")? } else { (x.send_at.0, 0) };
    if stores || relay {
        let key = crate::recordings::key_of(&x.recording);
        if let Some(&before) = reached.get(&key) { met_earlier(&x.recording, start, before)?; }
        if let Err(e) = entered {
            went.stop(format!("the recording {} could not be opened: {e}", x.recording.display()), out)?;
            return Ok(None);
        }
    }
    Ok(Some(if stores {
        visit.here().leg(sl, x.source, followed.bytes())?
    } else if relay {
        // The recording was found good when the send was; a search in it that fails now is retrace's fault, as it is in the store branch, unless it is the
        // budget that has run out.
        let here = visit.here();
        let asked = here.park_before_event(x.send_at.0 as usize).and_then(|()| here.last_to((here.n, here.k), x.source, followed.bytes()));
        let asked = match asked {
            Ok((asked, _)) => asked,
            Err(e) if e.starts_with(TOO_FAR) => { went.stop(e, out)?; return Ok(None); }
            Err(e) => return Err(format!("following a relayed send into {}: {e}", x.recording.display())),
        };
        Origin::at(x.source, asked)
    } else {
        // A file read, a write the index lacks, no earlier write: the leg is that write, as `explain` ends a chase at one today.
        Origin { stopped: parts, ..Origin::at(x.source, sl) }
    }))
}

/// The read a crossing is made at, as a step shows it: the call, its thread and its position, and the recording when it is not the one the user opened.
fn read_of(lw: &J, recording: Option<&Path>) -> Result<J, String> {
    let mut read = vec![("syscall", get_of(lw, "syscall").cloned().ok_or_else(|| bug("a read the chase crosses at has no call"))?)];
    read.push(("thread", get_of(lw, "thread").cloned().ok_or_else(|| bug("a read the chase crosses at has no thread"))?));
    read.push(("position", J::Arr({ let (n, k) = need_position(lw, "a read the chase crosses at")?; vec![J::UInt(n), J::UInt(k)] })));
    if let Some(r) = recording { read.push(("recording", J::Str(r.to_string_lossy().into_owned()))); }
    Ok(J::Obj(read))
}

/// A recording the chase comes back to is met earlier than it was left: a value moves backwards in time. If not, a crossing went wrong, which is
/// retrace's bug and is reported as one, not shown as an answer.
fn met_earlier(recording: &Path, start: (u64, u64), before: (u64, u64)) -> Result<(), String> {
    if start < before { return Ok(()); }
    Err(bug(format_args!("the chase came back to {} at {start:?}, which is not before {before:?}, where it was before", recording.display())))
}

/// Every object of `o` that holds a position says which recording it is in.
fn o_tag(o: &mut Origin, rec: &Path) {
    o.last_write = tagged(&o.last_write, rec);
    if let J::Obj(fields) = &mut o.last_write { for (k, x) in fields.iter_mut() { if *k == "rest" { *x = tagged(x, rec); } } }
    for (_, c) in &mut o.copies { *c = tagged(c, rec); }
    // A connection inside the leg holds its position in the report it carries.
    for v in &mut o.via {
        if let J::Obj(fields) = v { for (k, x) in fields.iter_mut() { if *k == "last_write" { *x = tagged(x, rec); } } }
    }
}

/// `lw` with a `computed` field `{file, line}` for the instruction `by`, and its `function` when it is not in that of the store: when the debug info gives it a
/// line that is not the store's. The two are null when that line is not one to go by.
fn with_computed(lw: J, by: Option<&Computed>) -> J {
    use crate::explain::{get, get_str, get_u64};
    let (J::Obj(mut v), Some(by)) = (lw.clone(), by) else { return lw };
    let loc = &by.at;
    let (file, line) = (get_str(loc, "file"), get_u64(loc, "line"));
    let named = get(loc, "function").is_some_and(|f| *f != J::Null);
    let same_fn = named && get(loc, "function") == get(&lw, "function");
    if let (true, Some(file), Some(line)) = (named, file, line) {
        if !same_fn || get(&lw, "line") != Some(&J::UInt(line)) || get_str(&lw, "file") != Some(file) {
            // A callee whose return value was stored is named; the writer's own function needs only the line.
            let known = by.known();
            v.push(("computed", if same_fn { without(&known, "function") } else { known }));
        }
    }
    J::Obj(v)
}

/// `c` at the end of `copies` after `crossings` crossings, unless the one before it is the same line on the same thread.
fn push_copy(copies: &mut Vec<(usize, J)>, crossings: usize, c: J) {
    // Without a line, the function is all that tells one copy from the next.
    let key = |j: &J| (get_of(j, "file").cloned(), get_of(j, "line").cloned(), get_of(j, "thread").cloned(),
                       get_of(j, "line").is_none_or(|l| *l == J::Null).then(|| get_of(j, "function").cloned()));
    if copies.last().is_some_and(|(n, p)| *n == crossings && key(p) == key(&c)) { return; }
    copies.push((crossings, c));
}

/// `j`, an object, without its field `key`.
fn without(j: &J, key: &str) -> J {
    match j { J::Obj(v) => J::Obj(v.iter().filter(|(k, _)| *k != key).cloned().collect()), other => other.clone() }
}

/// A number of 16 bytes of the type `ty`, or the bytes of what is none.
fn wide_text(bytes: &[u8], ty: &str) -> String {
    match (ty, <[u8; 16]>::try_from(bytes)) {
        ("u128", Ok(n)) => u128::from_le_bytes(n).to_string(),
        ("i128", Ok(n)) => i128::from_le_bytes(n).to_string(),
        _ => bytes.iter().map(|b| format!("{b:02x}")).collect(),
    }
}

/// What `explain` says for an operand whose address does not hold the value the panic message shows.
const NOT_FOUND: &str = "could not find where left is in memory";

/// Say that left's operand was not found, and give its JSON: no address, and the type when the debug info has it.
fn not_found<W: Write>(out: &mut W, ty: &Result<String, String>) -> Result<Vec<(&'static str, J)>, String> {
    line(out, format_args!("retrace:   {NOT_FOUND}"))?;
    Ok(vec![("address", J::Null), ("type", ty.as_ref().map_or(J::Null, |t| J::Str(t.clone()))), ("stopped", J::Str(NOT_FOUND.into()))])
}

/// Why the left operand's type is not known: the debug info does not have it, unless what kept lldb from telling was
/// its limit.
fn no_type_words(why: &str) -> String {
    if crate::tool::is_no_answer(why) { format!("its type could not be read, since {why}") } else { "its type is not in the debug info".to_string() }
}

/// `retrace:   said`, unless it has been said.
fn say_once<W: Write>(out: &mut W, done: &mut BTreeSet<String>, said: Option<String>) -> Result<(), String> {
    match said { Some(s) if done.insert(s.clone()) => line(out, format_args!("retrace:   {s}")), _ => Ok(()) }
}

/// A value to follow back: where it lies, just before the step `at` on `thread`, and what is known of it.
struct Subject<'a> {
    /// What the lines call it: `left`, or a place in it.
    name: &'a str,
    at: (u64, u64),
    thread: Option<u32>,
    addr: u64,
    size: u64,
    ty: &'a str,
    /// As what it is followed, where that is not the number that `message` shows.
    followed: Option<Followed>,
    message: Option<&'a str>,
    /// How many bytes its type has, where a type says so.
    typed: Option<u64>,
    /// Whether its size is only the least that holds it.
    guessed: bool,
    /// Whether the size is that of its type.
    known: bool,
    /// Whether it says which variant an enum is, and is no number of the program's.
    tag: bool,
    /// The program's own frame that the value was compared in.
    own: Option<&'a J>,
}

/// What a chase said: the fields of its JSON, the stores whose lines it gave, the position it ended at with the thread, the sentence on missing lines
/// where it went on from there, the command to go on with, and its notes.
struct Told { fields: Vec<(&'static str, J)>, stores: Vec<StoreKey>, answer: ((u64, u64), Option<u32>), further: Option<Option<String>>, ask: Option<String>, notes: Vec<String> }

/// The command that shows a position of the recording `trace`.
fn ask_for(trace: &str, n: u64, k: u64) -> String { format!("retrace debug {trace} --script 'goto {n} {k}; bt'") }

/// The position in a report of the debugger's.
fn pos_of(j: &J) -> (u64, u64) { match crate::explain::get(j, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (1, 0) }, _ => (1, 0) } }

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
            Err(crate::tool::ToolError::TimedOut) => return Err(crate::tool::no_answer("lldb", crate::tool::ATOS_SECS)),
            Err(e) => return Err(format!("lldb did not run: {e:?}")),
        };
        let text = format!("{}{}", String::from_utf8_lossy(&res.stdout), String::from_utf8_lossy(&res.stderr));
        crate::explain::left_type(&text).ok_or_else(|| "the debug info does not list the assert's left operand".to_string())
    }

    /// The address `summary` could not vouch for, of panic `pi` at `at`, when the message confirms that it is left's: the bytes there are exactly
    /// what it shows for left, a string's or a value's of the operand's type.
    fn confirmed_left(&mut self, pi: usize, at: (usize, u64), ty: &Result<String, String>, frames: &J, message: Option<&str>) -> Option<u64> {
        use crate::explain::{confirms_left, holds_string, is_str_type, left_type_of_name, quoted_value, shows};
        let addr = self.unconfirmed.get(pi).copied().flatten()?;
        self.cmd_goto(at.0, at.1, &mut std::io::sink()).ok()?;
        let ty = ty.clone().ok().or_else(|| assert_failed_name(frames).and_then(left_type_of_name));
        let string = message.and_then(|m| quoted_value(m, "left:")).filter(|_| ty.as_deref().is_none_or(is_str_type));
        let sess = self.sess();
        let mut read = |va: u64, len: usize| sess.read_mem_prefix(va, len);
        confirms_left(message, |shown| match (&string, &ty) {
            (Some(want), _) => holds_string(&mut read, addr, want),
            (None, Some(t)) => shows(&read(addr, 8), t, shown) == Some(true),
            (None, None) => false,
        }).then_some(addr)
    }

    /// M69: the first place in the operands at `left` and `right` where they differ, at the panic at `(n, k)`, by the types that the `assert_failed`
    /// starting at `start` has for them. `None` where no place that can be compared does. One whose two values `message` shows comes first.
    fn place_that_differs(&mut self, (n, k): (usize, u64), start: u64, (left, right): (u64, u64), message: Option<&str>) -> Result<Option<crate::shape::Place>, String> {
        use crate::{explain::{decode_value, has_word, sides}, shape::What};
        let types = self.with_sources(|sources| sources.operands(start)).unwrap_or_else(|| Err("the program has no image at the panic".into()))?;
        self.cmd_goto(n, k, &mut std::io::sink())?;
        let sess = self.sess();
        let shown = |what: &What| sides(message.unwrap_or_default()).is_none_or(|(left, right)| {
            let both = |l: &str, r: &str| has_word(left, l) && has_word(right, r);
            match what {
                What::Value { ty, left, right } if left.len() <= 16 => {
                    let text = |v: &[u8]| match (ty.as_str(), v) {
                        ("f32", &[a, b, c, d]) => format!("{:?}", f32::from_le_bytes([a, b, c, d])),
                        ("f64", _) if v.len() == 8 => format!("{:?}", f64::from_le_bytes(v.try_into().expect("8 bytes"))),
                        _ => decode_value(v, ty).unwrap_or_else(|| wide_text(v, ty)),
                    };
                    // A character is printed between quotes.
                    ty == "char" || both(&text(left), &text(right))
                }
                What::Variant { left, right } => both(left, right),
                What::Value { .. } | What::Text { .. } | What::Length { .. } => true,
            }
        });
        Ok(types.first_difference((left, right), &mut |va, len| sess.read_mem_prefix(va, len), &shown))
    }

    /// Whether the left operand at `addr` is a string and where its bytes are: its type says so, or the panic message's
    /// left value is a quoted string when the debug info has no type. The bytes are found by matching, never by a field order.
    fn string_operand(&mut self, n: usize, k: u64, addr: u64, ty: &Result<String, String>, message: Option<&str>) -> StrOp {
        use crate::explain::{find_string, first_difference, is_str_type, quoted_value};
        let left = message.and_then(|m| quoted_value(m, "left:"));
        // `None` holds no bytes: it is told as any other type is.
        if message.and_then(crate::explain::shown_left) == Some("None") { return StrOp::No; }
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
            Some(p) => StrOp::Found { p, len: left.len(), i, byte: left[i], equal, followed: Box::new(Followed::text(&left, &right, i, p + i as u64)) },
            None => StrOp::Lost(format!("the operand is a string, but its {} bytes were not found at {addr:#x} or one pointer away", left.len())),
        }
    }

    /// The window of up to `CHASE_WINDOW` instructions that ends at `(n, k)`, single-stepped on thread `t`: each
    /// instruction's pc, word, general registers and condition flags before it, the last being the instruction at
    /// `(n, k)` itself.
    /// Returns the position of the first. Within one landmark only one thread runs, so these are its own, callees
    /// included.
    fn chase_window(&mut self, n: usize, k: u64, t: u32) -> Result<(u64, Vec<crate::explain::Step>), String> {
        let k0 = k.saturating_sub(CHASE_WINDOW);
        let from = self.pinned(n, k0).map_or(0, |(p, _)| p);
        self.budget.borrow().fits(k - from)?;
        // Checkpoints are kept where the window starts and would start once grown, so that growing it steps only what is new. With them go the
        // nearest of the older ones before them, `PINS` in all and as many as `pin_budget` holds: each is the program's memory. A start that
        // cannot be kept is not stepped to.
        let mut starts: Vec<u64> = window_starts(k).filter(|&s| s > from && s <= k0).collect();
        let room = if starts.is_empty() { PINS } else { self.pin_room(n)? };
        starts.truncate(room);
        let mut older: Vec<u64> = self.pins.iter().filter(|p| p.0 == n && p.1 <= from).map(|p| p.1).collect();
        older.sort_unstable_by_key(|&s| std::cmp::Reverse(s));
        older.truncate(room - starts.len());
        // The furthest first, one pass. The older ones that are not kept go once it has started from the nearest of them.
        starts.reverse();
        for (i, &s) in starts.iter().enumerate() {
            let stepped = self.reach(n, s)?;
            if i == 0 { self.pins.retain(|p| p.0 == n && older.contains(&p.1)); }
            let checkpoint = Rc::new(self.cache.checkpoint_of(n, s, self.sess()));
            // The cache has it too, as it has what a seek steps to: what seeks on its own, as a search does, then starts from it.
            if stepped > 0 { self.cache.record_and_maybe_insert(n, s, stepped, |_| checkpoint.clone()); }
            self.pins.push((n, s, checkpoint));
        }
        let steps = self.stepped(n, t, k0, k)?;
        // The memory of a later checkpoint may have grown by the pages it has run through since.
        self.pins.retain(|p| p.0 == n && (starts.contains(&p.1) || older.contains(&p.1)));
        self.pins.sort_by_key(|p| std::cmp::Reverse(p.1));
        let (mut held, budget) = (0, self.pin_budget);
        self.pins.retain(|p| { held += p.2.approx_bytes(); held <= budget });
        Ok((k0, steps))
    }

    /// How many checkpoints of landmark `n` `pin_budget` holds, up to `PINS`. No system call falls inside a landmark, so all of one have about the
    /// same memory, which is measured where the cursor is, or at the landmark's start, which no step is run to reach.
    fn pin_room(&mut self, n: usize) -> Result<usize, String> {
        if self.session.is_none() || self.n != n { self.reseek(n, 0)?; }
        let each = self.sess().memory_bytes().max(1);
        Ok((self.pin_budget / each).min(PINS))
    }

    /// The nearest checkpoint kept at or before step `k` of landmark `n`, and its step.
    fn pinned(&self, n: usize, k: u64) -> Option<(u64, Rc<SessionCheckpoint>)> {
        self.pins.iter().filter(|p| p.0 == n && p.1 <= k).max_by_key(|p| p.1).map(|p| (p.1, p.2.clone()))
    }

    /// The cursor at `(n, k)`, from a checkpoint kept for a window when there is one, so that what `fits` was asked about is the most that is stepped.
    /// The cache may have let go of its own. The steps run from such a checkpoint are returned: what a seek without one runs, the cache has seen.
    fn reach(&mut self, n: usize, k: u64) -> Result<u64, String> {
        let Some((p, checkpoint)) = self.pinned(n, k) else { return self.reseek(n, k).map(|()| 0) };
        self.session = None; // one VM per process
        let mut session = ReplaySession::from_checkpoint_decoded(&self.cache.decoded(&self.trace)?, &checkpoint)?;
        session.step_insns(k - p)?;
        self.budget.borrow_mut().charge(k - p);
        (self.session, self.n, self.k, self.phase) = (Some(session), n, k, Phase::Bp);
        Ok(k - p)
    }

    /// Make the window that starts at `(n, k0)` longer, from the landmark's start at the most and to `WINDOW_MAX` at the longest: only the steps before
    /// it are run.
    fn grow_window(&mut self, n: usize, t: u32, k0: &mut u64, steps: &mut Vec<crate::explain::Step>) -> Result<(), String> {
        let end = *k0 + steps.len() as u64 - 1;
        // A window that may not be made longer has its whole landmark still to step.
        let Some(from) = grown(end, *k0) else { return Err(too_far(self.budget.borrow().spent.saturating_add(end))) };
        self.budget.borrow().fits(*k0 - self.pinned(n, from).map_or(0, |(p, _)| p))?;
        let mut longer = self.stepped(n, t, from, *k0 - 1)?;
        longer.reserve_exact(steps.len());
        longer.append(steps);
        (*k0, *steps) = (from, longer);
        Ok(())
    }

    /// The instructions of thread `t` from `(n, k0)` to `(n, k)`, the last not run.
    fn stepped(&mut self, n: usize, t: u32, k0: u64, k: u64) -> Result<Vec<crate::explain::Step>, String> {
        self.reach(n, k0)?;
        if self.sess().current_thread() != t { return Err(format!("thread {t} is not the one running at ({n}, {k0})")); }
        let mut steps = Vec::with_capacity((k - k0 + 1) as usize);
        let (mut j, mut log) = (k0, Vec::new());
        loop {
            let (mut step, word) = self.step_here(t)?;
            if j < k {
                if self.sess_mut().step_watched()? != Stepped::Retired { return Err(format!("window {n} ends after {} instruction(s); cannot step {}", j - k0, k - k0)); }
            }
            // The first instruction to run in a page of a system library is not in memory before it runs, and is after.
            step.word = word.or_else(|| self.word_at(step.pc)).ok_or_else(|| format!("the instruction at {:#x} is not readable", step.pc))?;
            steps.push(step);
            if j == k { break; }
            j += 1;
            // A run logs what the instructions after its first found, and its first is the one here.
            let (mut first, word) = self.step_here(t)?;
            log.clear();
            let ran = self.sess_mut().run_ahead_logged(k - j, &mut log);
            if ran == 0 { continue; }
            first.word = word.ok_or_else(|| bug(format_args!("the instruction at {:#x} ran and is not readable", first.pc)))?;
            steps.push(first);
            j += ran;
            steps.extend(log.iter().map(|r| {
                let mut x = [0u64; 32];
                x[..31].copy_from_slice(&r.x);
                x[31] = r.sp;
                crate::explain::Step { pc: r.pc, word: r.word, x, nzcv: ((r.pstate >> 28) & 0xf) as u8 }
            }));
        }
        if steps.len() as u64 != k - k0 + 1 { return Err(bug(format_args!("a window of {} steps holds {}", k - k0 + 1, steps.len()))); }
        self.budget.borrow_mut().charge(k - k0);
        Ok(steps)
    }

    fn word_at(&self, pc: u64) -> Option<u32> { self.sess().read_mem(pc, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) }

    /// Whether step `j` took away the rest of a register that a function it had called left there: a caller's `and w0, w0, #0xff` widens a `u8` of 255, and computes nothing. Nor does its `strb`
    /// cut that. `(n, k0)` is the position of the first of `steps`, which end where the cursor is, on thread `t`. Where what came back waited for step `j` over a system call, it is followed to
    /// where it was put away. Where that can't be, `true`: no line is known to have cut it.
    fn only_widens(&mut self, (n, k0, t): (usize, u64, u32), steps: &[crate::explain::Step], j: usize) -> Result<bool, String> {
        let Some((reg, len)) = keeps_fewer(steps, j).or_else(|| keeps_lower_half(&steps[j])) else { return Ok(false) };
        self.had_no_more((n, k0, t), steps, j, (reg, len), false)
    }

    /// Whether the number in `reg` just before step `j` has, or can have, no more than `len` bits: the function was given it so, or had it back so from one that it called. `doubt`: also where a function
    /// that it had it back from returns something that is no number, or nothing says what. Where the number is known to have had more, the step is noted in `given_whole`. Moves the cursor as `only_widens` does.
    fn had_no_more(&mut self, (n, k0, t): (usize, u64, u32), steps: &[crate::explain::Step], j: usize, (reg, len): (u8, u32), doubt: bool) -> Result<bool, String> {
        let at = (n, k0 + j as u64);
        if let Some(known) = self.widens_a_result((steps, j), reg, (len, doubt), at) { return Ok(known); }
        let first = match crate::cuts::waited(steps, j, reg) { crate::cuts::Waited::No => return Ok(self.is_given_no_more(steps, j, (reg, len), at)), waited => waited };
        // C widens its own results, and a caller in C the arguments: what C masks, it cuts. What lies above 4 bytes, nobody has cleared.
        if !doubt && self.returns(steps[j].pc) == crate::source::Returned::Widened { return Ok(false); }
        let key = (at.0, at.1, len, doubt);
        if let Some(&known) = self.widening.get(&key) { return Ok(known); }
        let known = self.came_back_with((n, k0, t), (steps, j), (first, reg), (len, doubt));
        self.reseek(n, k0 + steps.len() as u64 - 1)?;
        let known = match known { Err(why) if why.starts_with(TOO_FAR) => true, known => known? };
        // With no steps left it is no answer, and none for a later command either.
        if !crate::slice::gone_back() { self.widening.insert(key, known); }
        Ok(known)
    }

    /// `given_short`. `asked` is noted where the function was given more.
    fn is_given_no_more(&mut self, steps: &[crate::explain::Step], j: usize, (reg, len): (u8, u32), asked: (usize, u64)) -> bool {
        let short = self.given_short(steps, j, reg, len);
        if !short && crate::cuts::is_given(steps, j, reg) && !crate::slice::gone_back() { self.given_whole.insert(asked); }
        short
    }

    /// Whether the function of step `j` was given the number in `reg` by a caller that can have cut it to `len` bits: one of its parameters is, or may be, shorter than 4 bytes, or 4 where `len` is
    /// that. C widens what it hands over, but not to more than 4.
    fn given_short(&self, steps: &[crate::explain::Step], j: usize, reg: u8, len: u32) -> bool {
        // Of the one that has it, where the store of step `j` put away a register of its caller's.
        let Some(pc) = crate::cuts::given_at(steps, j, reg).map(|at| steps[at].pc) else { return false };
        if self.optimised(pc) == Some(false) && crate::cuts::is_given_as_more(steps, j, reg, len) { return false; }
        if len == 32 { !self.takes_none_below(pc, 8) } else { self.returns(pc) != crate::source::Returned::Widened && !self.takes_no_short_number(pc) }
    }

    /// `had_no_more` of the number in `reg` just before step `j`, where a `ret` in `steps` left it there. `asked` is noted where that function is known to return more.
    fn widens_a_result(&mut self, (steps, j): (&[crate::explain::Step], usize), reg: u8, (len, doubt): (u32, bool), asked: (usize, u64)) -> Option<bool> {
        match crate::cuts::result_of(steps, j, reg, 32) {
            Ok(ret) => ret.map(|ret| {
                let pc = steps[ret].pc;
                let known = len < 32 || self.bits_returned(pc).is_some();
                let no_more = if known { self.returns_no_more(pc, len) } else { doubt };
                if known && !no_more && !crate::slice::gone_back() { self.given_whole.insert(asked); }
                no_more
            }),
            // Unoptimised code widens a result at the call, or puts it away while it makes one more: what waited for so many steps is the number.
            Err(crate::cuts::TooMany) => Some(doubt || len < 32 && self.optimised(steps[j].pc) != Some(false)),
        }
    }

    /// Whether the function that has the `ret` at `pc` returns no more than `len` bits. Where it returns a longer type, the mask is a cut of the caller's. In optimised code too: the compiler
    /// makes one function of two only where their integers have as many bits. Of 4 bytes the type has to be known: nothing widens an `int` to 8.
    fn returns_no_more(&self, pc: u64, len: u32) -> bool {
        if len == 32 { return self.bits_returned(pc).is_some_and(|bits| bits <= len); }
        match self.returns(pc) {
            crate::source::Returned::Bits(bits) => bits <= len,
            crate::source::Returned::Widened => false,
            crate::source::Returned::Unknown => true,
        }
    }

    /// `had_no_more` of the number in `reg` just before step `i`, which `waited` there from before `steps`, or before a load of them. Moves the cursor.
    fn came_back_with(&mut self, (mut n, mut k0, mut t): (usize, u64, u32), (steps, mut i): (&[crate::explain::Step], usize), (mut waited, mut reg): (crate::cuts::Waited, u8), (len, doubt): (u32, bool)) -> Result<bool, String> {
        use crate::cuts::{waited as wait, Waited};
        let (asked, mut steps) = ((n, k0 + i as u64), std::borrow::Cow::Borrowed(steps));
        for _ in 0..CHASE_HOPS {
            let (load, addr) = match waited {
                Waited::No => return Ok(self.is_given_no_more(&steps, i, (reg, len), asked)),
                Waited::In(load, addr) => (load, addr),
                Waited::Before => {
                    // `i` is the step that is asked about: the mask, or the store that put the register away.
                    if k0 == 0 { return Ok(true); }
                    let k = k0 + i as u64;
                    let mut longer = steps.into_owned();
                    if self.grow_window(n, t, &mut k0, &mut longer).is_err() { return Ok(true); }
                    let at = (k - k0) as usize;
                    if let Some(known) = self.widens_a_result((&longer[..], at), reg, (len, doubt), asked) { return Ok(known); }
                    (waited, i, steps) = (wait(&longer, at, reg), at, longer.into());
                    continue;
                }
            };
            let from = (n, k0 + load as u64);
            self.reseek(from.0, from.1)?;
            let Some(held) = self.sess().read_mem(addr, 4) else { return Ok(true) };
            let lw = match self.last_to(from, addr, Kept::from(held.as_slice())) {
                Ok((lw, None)) => lw,
                Ok(_) => return Ok(false),
                Err(why) if why.starts_with(TOO_FAR) => return Err(why),
                Err(_) => return Ok(true),
            };
            // What a system call wrote is no result of a function.
            let (Some("store"), Some((sn, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(false) };
            let (start, there) = self.chase_window(sn as usize, k, thread)?;
            (n, k0, t) = (sn as usize, start, thread);
            let at = (k - k0) as usize;
            let Some(crate::slice::Live { reg: crate::a64::Reg::X(r), lo: 0, .. }) = crate::slice::stored(&there[at], addr, 4) else { return Ok(false) };
            if let Some(known) = self.widens_a_result((&there[..], at), r, (len, doubt), asked) { return Ok(known); }
            (waited, reg, i, steps) = (wait(&there, at, r), r, at, there.into());
        }
        Ok(true)
    }

    /// The registers of thread `t` before the instruction it is at, and the instruction's word, which is not in the `Step` because it may not be readable.
    pub(super) fn step_here(&self, t: u32) -> Result<(crate::explain::Step, Option<u32>), String> {
        let ctx = self.sess().thread_ctx(t as usize).ok_or_else(|| format!("no such thread: {t}"))?;
        let mut x = [0u64; 32];
        x[..31].copy_from_slice(&ctx.regs.x);
        x[31] = ctx.regs.sp_el0;
        let step = crate::explain::Step { pc: ctx.regs.pc, word: 0, x, nzcv: ((ctx.regs.cpsr >> 28) & 0xf) as u8 };
        Ok((step, self.word_at(ctx.regs.pc)))
    }

    /// `function`, `file` and `line` of the instruction at `pc`, as the cursor's epoch names them.
    fn chase_loc(&self, pc: u64) -> J {
        let (f, _) = self.pc_fields(Some(pc));
        J::Obj(f.into_iter().filter(|(k, _)| matches!(*k, "function" | "file" | "line")).collect())
    }

    /// The mask or short store in a function of another language than Rust's that left what the last step of `steps` wrote at `addr`, in `own` bytes: the lowest byte or two of a register
    /// that had more.
    fn cut_in_c(&self, steps: &[crate::explain::Step], addr: u64, own: u64) -> Option<usize> {
        let s = steps.len() - 1;
        let crate::slice::Live { reg: crate::a64::Reg::X(r), lo: 0, .. } = crate::slice::stored(&steps[s], addr, own)? else { return None };
        let all = crate::bits::low(8 * own as u32);
        let t = crate::slice::trace_bits(steps, s, r, all);
        let written = steps[s].x[usize::from(r)] & all;
        t.trail.iter().chain(&t.kept).copied().filter(|&j| {
            keeps_fewer(steps, j).is_some_and(|(reg, len)| len < 32 && u64::from(len) <= 8 * own && steps[j].x[usize::from(reg)] & crate::bits::low(len) == written)
                && self.has_line(steps, j) && self.returns(steps[j].pc) == crate::source::Returned::Widened
        }).max()
    }

    /// The `sxtb` or `sxth` among the steps that the walk went through (`spots`) that made another number of a parameter, in a function that takes no short one: `n as i8` of an `i32` of 237,
    /// which is -19. The bytes that are followed it left as they were, so the walk went on past it.
    /// The step has to have left the number that is `held`: where that is the 237 that a later cast made of the -19 again, the line made another number.
    fn cut_by_its_sign(&self, steps: &[crate::explain::Step], spots: &[(usize, Spot, u64)], held: Kept) -> Option<usize> {
        let number = crate::made::Num::read(held.bytes, Some(held.of_text.filter(|_| held.all())?))?;
        spots.iter().find_map(|&(j, spot, _)| {
            let Spot::Reg(crate::explain::Loc { reg: crate::a64::Reg::X(r), .. }) = spot else { return None };
            let word = steps.get(j)?.word;
            // sxtb and sxth, into 4 bytes or 8
            if word & 0x7fbf_0000 != 0x1300_0000 || !matches!(word >> 10 & 63, 7 | 15) || word >> 5 & 31 != u32::from(r) { return None; }
            let left = crate::slice::result(steps, j)? & crate::bits::low(32);
            let changed = left != steps[j].x[usize::from(r)] & crate::bits::low(32);
            let is_held = crate::made::Num::read(&(left as u32).to_le_bytes(), Some(true)) == Some(number);
            (changed && is_held && crate::cuts::is_given(steps, j, r) && self.has_line(steps, j) && self.takes_no_short_number(steps[j].pc)).then_some(j)
        })
    }

    /// M62 T3b: follow the value the store at `(n, k)` on thread `t` wrote to `addr` (`size` bytes) back to the
    /// memory it was read from, through registers, spills, copies and `memcpy`, and name that memory's writer; and
    /// again from that writer if it too only copied the value, up to `CHASE_HOPS` times. Leaves the cursor at the
    /// last writer it found. `held` is what those bytes are, which every place it goes back to must hold.
    fn chase_value<'a>(&mut self, n: usize, k: u64, t: u32, addr: u64, held: impl Into<Kept<'a>>, hop0: usize) -> Chase {
        let mut held = held.into();
        let (mut at, mut a, mut size, mut less) = ((n, k, t), addr, held.bytes.len() as u64, None);
        let mut last: Option<Origin> = None;
        let mut seen: Vec<Seen> = Vec::new();
        let mut pieced = 0;
        for hop in hop0..=CHASE_HOPS {
            let stuck = |last: Option<Origin>, why: String| match last {
                Some(o) => Chase::Origin(Origin { stopped: Some(why), ..o }),
                None => Chase::Stuck(why),
            };
            let walked = self.chase_window(at.0, at.1, at.2).and_then(|(k0, steps)| {
                let s = steps.len() - 1;
                let mut spots = Vec::new();
                let own = held.own(&steps, a);
                let (w, whole) = crate::explain::walk_from(&steps, s, a, (own, held.plain), &mut spots)?;
                let read = match w { crate::explain::Walk::Mem { addr, at } => Some((at, Spot::Mem(addr), whole)), _ => None };
                self.held_at((at.0, k0, at.2), spots.iter().copied().chain(read), held)?;
                let signed = self.cut_by_its_sign(&steps, &spots, held);
                // The steps that took it out of a word with others in it, from the value back to the memory that the walk ends at. A mask that left nothing out took it out of nothing.
                let left_out = |s: &crate::explain::Step| crate::bits::taken(s.word, s.nzcv, &s.x)
                    .is_some_and(|run| run.first > 0 || s.x[usize::from(run.reg)] & crate::bits::low(8 * crate::slice::width_of(s.word) as u32) & !crate::bits::low(run.len) != 0);
                let took: Vec<usize> = match w {
                    crate::explain::Walk::Mem { at, .. } => spots.iter().filter(|(i, spot, _)| *i > at && matches!(spot, Spot::Reg(_))).map(|(i, ..)| *i)
                        .filter(|&i| left_out(&steps[i]) && self.step_takes_bits_out(&steps, i)).collect(),
                    _ => vec![],
                };
                let places = spots.into_iter().filter_map(|(i, spot, _)| match spot { Spot::Mem(addr) => Some((i, addr)), Spot::Reg(_) => None });
                seen.extend(places.map(|(i, addr)| Seen { n: at.0, k: k0 + i as u64, addr, block: self.block_copied(at.0, &steps, i) }));
                Ok((k0, steps, w, own, whole, signed, took))
            });
            let (k0, steps, w, own, whole, signed, took) = match walked { Ok(r) => r, Err(e) => return stuck(last, e) };
            // What stored the value the walk is of, for the chase to go on from when it was computed there.
            let stored = Point { n: at.0, k: at.1, thread: at.2, addr: a, size: own, read: false };
            if own < size { (size, held, less) = (own, held.first(own as usize), Some(Less::Whole(own))); }
            if let Some(j) = signed {
                let by = Computed { at: self.chase_loc(steps[j].pc), lined: true, near: self.is_near(steps[j].pc) };
                return match last {
                    Some(o) => Chase::Origin(Origin { last_write: with_computed(o.last_write, Some(&by)), point: Some(stored), less: less.or(o.less), ..o }),
                    None => Chase::Computed { pos: (at.0 as u64, k0 + j as u64), by: Some(by), point: stored },
                };
            }
            match w {
                crate::explain::Walk::Computed { at: i } | crate::explain::Walk::Unclear { at: i } => {
                    // A step that made the whole number did not make the part of it that is followed.
                    let sure = matches!(w, crate::explain::Walk::Computed { .. }) && held.all();
                    // Nor is a step named for it that left another number.
                    let number = crate::made::le(held.bytes).map(|n| Number::new(n, 8 * held.bytes.len() as u32));
                    // A number is cut by two shifts, of which the second made what is left, with a store between them where the code is not optimised.
                    let made = |i: usize| number.and_then(|n| check::made(&steps, i, n, None));
                    let maker = if made(i) == Some(false) { (i + 1..steps.len() - 1).take(3).find(|&j| made(j) == Some(true)) } else { Some(i) };
                    let sure = sure && check::stands(Some(maker.is_some()), || format!("computed at {:#x}, of {:x?}: {}", steps[i].pc, held.bytes, check::at(&steps, i)));
                    let widens = match maker.filter(|_| sure) { Some(made) => self.only_widens((at.0, k0, at.2), &steps, made).unwrap_or(true), None => false };
                    // Of a value that is followed by the byte that a mask left, the register had that byte before: in C the mask is a cut all the same.
                    let by = maker.filter(|_| sure && !widens).map(|made| Computed { at: self.chase_loc(steps[made].pc), lined: self.has_line(&steps, made), near: self.is_near(steps[made].pc) })
                        .or_else(|| if maker.is_none() { self.cut_in_c(&steps, a, own).filter(|&j| j == i).map(|j| Computed { at: self.chase_loc(steps[j].pc), lined: true, near: self.is_near(steps[j].pc) }) } else { None });
                    // Nor is a step named that left another number in a longer type: the 237 of which the lowest byte is -19. A sum of two `i16` leaves 64536 for -1000, and made that number.
                    let part = held.first(whole as usize);
                    let bits = 8 * part.bytes.len() as u32;
                    let below = crate::made::le(part.bytes).filter(|n| part.below && part.all() && bits < 32 && n >> (bits - 1) & 1 == 1).map(|n| (n | !crate::bits::low(bits)) as u32);
                    let other = below.zip(maker).is_some_and(|(v, made)| {
                        let pc = steps[made].pc;
                        crate::slice::result(&steps, made).is_some_and(|left| left as u32 != v) && match crate::cast::checked_in(&steps, made).or_else(|| self.wraps_in(pc).map(|(n, _)| n)) {
                            Some(n) => n > bits,
                            None => self.bits_returned(pc).is_some_and(|n| n > bits) && self.takes_no_short_number(pc),
                        }
                    });
                    let by = by.filter(|_| !other);
                    return match last {
                        // The value the last writer stored was made here: its line, when that is not the store's own.
                        Some(o) => Chase::Origin(Origin { last_write: with_computed(o.last_write, by.as_ref()), point: Some(stored), less: less.or(o.less), ..o }),
                        None => Chase::Computed { pos: (at.0 as u64, k0 + i as u64), by, point: stored },
                    };
                }
                crate::explain::Walk::Before => {
                    // What was cut can have come from before the window, over a system call. A mask in C is the program's own cut all the same, and its line is where the value was made.
                    if let Some(j) = self.cut_in_c(&steps, a, own) {
                        let by = Computed { at: self.chase_loc(steps[j].pc), lined: true, near: self.is_near(steps[j].pc) };
                        return match last {
                            Some(o) => Chase::Origin(Origin { last_write: with_computed(o.last_write, Some(&by)), point: Some(stored), less: less.or(o.less), ..o }),
                            None => Chase::Computed { pos: (at.0 as u64, k0 + j as u64), by: Some(by), point: stored },
                        };
                    }
                    return stuck(last, if k0 == 0 { "the value came from before the last system call".into() }
                                       else { format!("the value came from before the {CHASE_WINDOW}-instruction window") });
                }
                crate::explain::Walk::Mem { addr: from, at: i } => {
                    if hop + pieced >= CHASE_HOPS { return stuck(last, format!("it was copied more than {CHASE_HOPS} times")); }
                    // Some of its bits are above what the number had before a step made it longer: that step made them, and the arithmetic says of what.
                    if held.cut.is_some_and(|bits| u64::from(bits.first + bits.width) > 8 * whole) {
                        return match last {
                            Some(o) => Chase::Origin(Origin { point: Some(stored), less: less.or(o.less), ..o }),
                            None => Chase::Computed { pos: (at.0 as u64, k0 + i as u64), by: None, point: stored },
                        };
                    }
                    if whole < size { (held, less) = (held.first(whole as usize), Some(Less::Whole(whole))); }
                    let (mut from, mut pc, mut there, mut reader) = (from, steps[i].pc, (at.0, k0 + i as u64), at.2);
                    let found = self.last_to(there, from, held).and_then(|found| self.all_of(there, from, found, &mut held, &mut less));
                    let (mut lw, mut stopped) = match found { Ok(found) => found, Err(e) => return stuck(last, e) };
                    size = held.bytes.len() as u64;
                    // Where several stores only brought it on in pieces, it is followed from where it was whole.
                    let mut in_pieces: Vec<J> = Vec::new();
                    while stopped.as_deref() == Some(IN_PARTS) && hop + pieced < CHASE_HOPS {
                        let Ok(Some(w)) = self.whole_before(there, from, held) else { break };
                        let (mut fewer, mut short) = (held, less);
                        let Ok((next, parts)) = self.last_to(w.at, w.addr, held).and_then(|found| self.all_of(w.at, w.addr, found, &mut fewer, &mut short)) else { break };
                        if fewer.bytes.len() != held.bytes.len() || self.holds(&next, held).is_err() { break; }
                        seen.push(Seen { n: there.0, k: there.1, addr: from, block: None });
                        in_pieces.extend(crate::explain::own_copy(&lw));
                        pieced += 1;
                        (from, pc, there, reader) = (w.addr, w.pc, w.at, w.thread);
                        seen.extend(w.seen);
                        (lw, stopped) = (next, parts);
                    }
                    let load = self.chase_loc(pc);
                    let load = if self.is_near(pc) { with_near(load) } else { load };
                    if let Err(why) = self.holds(&lw, held) { return stuck(last, why); }
                    // M65 D9: a byte a read took from a stream the program wrote is followed across to the send's buffer: the
                    // chase goes on from the store that filled it, as one more hop. A relay (the sender's own bytes were
                    // received) is crossed too, each crossing counted against the hop limit.
                    let mut crossed: Vec<J> = Vec::new();
                    let mut src = from;
                    let mut relays = 0;
                    while stopped.is_none() && get_of(&lw, "kind") == Some(&J::Str("received".into())) {
                        let parts;
                        (lw, parts) = match self.across_send(lw.clone(), &mut held, &mut less) {
                            Ok(asked) => asked,
                            // Who wrote the number there is not known, and that it was sent from there is.
                            Err(why) => { (lw, stopped) = (without(&lw, "sender_last_write"), Some(why)); break; }
                        };
                        size = held.bytes.len() as u64;
                        let Some(sl) = get_of(&lw, "sender_last_write").cloned() else { break };
                        let entry = |lw: &J| J::Obj(vec![("address", hex(from)), ("load", load.clone()), ("last_write", without(lw, "sender_last_write"))]);
                        let source = get_of(&lw, "sent").and_then(|s| crate::explain::get_str(s, "source_address"))
                            .and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok());
                        match (get_of(&sl, "kind"), source) {
                            (Some(J::Str(k)), Some(source)) if k == "store" => { seen.extend(sent_from(&lw)); crossed.push(entry(&lw)); src = source; (lw, stopped) = (sl, parts); break; }
                            (Some(J::Str(k)), _) if k == "received" && parts.is_none() && hop + pieced + relays < CHASE_HOPS => {
                                relays += 1;
                                crossed.push(entry(&lw));
                                match self.relay(&sl, size) {
                                    Ok(next) => {
                                        if let Err(why) = self.holds(&next, held) { return stuck(last, why); }
                                        lw = next;
                                    }
                                    Err(e) if e.starts_with(TOO_FAR) => return stuck(last, e),
                                    // A relay search that fails is a bug to report, not a place to stop quietly.
                                    Err(e) => return Chase::Bug(format!("following a relayed send: {e}")),
                                }
                            }
                            _ => { stopped = parts; break; }
                        }
                    }
                    let next = match (get_of(&lw, "found"), get_of(&lw, "kind")) {
                        (Some(J::Bool(true)), Some(J::Str(k))) if k == "store" && stopped.is_none() => {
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
                    // What a line of the program's took out of a word, as a getter does, it copied. It is nearer to the value than what this hop crossed.
                    let here = last.as_ref().map_or(0, |o| o.via.len());
                    let line_of = |j: &J| (get_of(j, "file").cloned(), get_of(j, "line").cloned());
                    let stored_by = self.chase_loc(steps[steps.len() - 1].pc);
                    for j in took {
                        let by = self.chase_loc(steps[j].pc);
                        // The line of the store that this hop starts at is named already.
                        if !crate::explain::is_own_line(&by) || line_of(&by) == line_of(&stored_by) { continue; }
                        let J::Obj(mut by) = by else { continue };
                        by.extend([("thread", J::UInt(at.2.into())), ("position", J::Arr(vec![J::UInt(at.0 as u64), J::UInt(k0 + j as u64)]))]);
                        push_copy(&mut copies, here, J::Obj(by));
                    }
                    for c in in_pieces { push_copy(&mut copies, here, c); }
                    if next.is_some() { if let Some(c) = crate::explain::own_copy(&lw) { push_copy(&mut copies, via.len(), c); } }
                    // Nothing wrote it: what the memory is depends on how the load's address was made.
                    let unwritten = get_of(&lw, "found") == Some(&J::Bool(false));
                    if !unwritten && there == (at.0, k0 + i as u64) { seen.push(Seen { n: at.0, k: there.1, addr: from, block: self.block_copied(at.0, &steps, i) }); }
                    let point = unwritten.then_some(Point { n: there.0, k: there.1, thread: reader, addr: from, size, read: true });
                    last = Some(Origin { address: from, load, last_write: lw, stopped, via, copies, point, seen: seen.clone(), less });
                    match next {
                        Some(((wn, wk), wt)) => { at = (wn, wk, wt); a = src; }
                        None => return Chase::Origin(last.expect("just set")),
                    }
                }
            }
        }
        Chase::Stuck("the hop limit".into())
    }

    /// The leg that starts at `lw`, the last write to the bytes `held` at `addr`: the chase from there when it is a store or a read of what the program
    /// itself sent, and `lw` alone when it is anything else, which is where the leg ends.
    fn leg<'a>(&mut self, lw: J, addr: u64, held: impl Into<Kept<'a>>) -> Result<Origin, String> {
        let held = held.into();
        use crate::explain::{get_str, get_u64, own_copy};
        if get_of(&lw, "part").is_some() {
            let Some(mut o) = self.leg_of_pieces(&lw, addr, held)? else { return Ok(Origin { stopped: Some(IN_PARTS.into()), ..Origin::at(addr, lw) }) };
            if let Some(c) = own_copy(&lw) { o.copies.insert(0, (0, c)); }
            return Ok(o);
        }
        if get_str(&lw, "kind") != Some("store") {
            return match self.chase_received(&lw, addr, held) { Some(Chase::Origin(o)) => Ok(o), Some(Chase::Bug(e)) => Err(e), _ => Ok(Origin::at(addr, lw)) };
        }
        let (n, k) = need_position(&lw, "a store")?;
        let mut o = match self.chase_value(n as usize, k, get_u64(&lw, "thread").unwrap_or(0) as u32, addr, held, 0) {
            Chase::Origin(o) => o,
            Chase::Computed { by, point, .. } => Origin { less: held.less(point.size), point: Some(point), ..Origin::at(addr, with_computed(lw.clone(), by.as_ref())) },
            Chase::Stuck(why) => Origin { stopped: Some(why), ..Origin::at(addr, lw.clone()) },
            Chase::Bug(e) => return Err(e),
        };
        // The store the leg starts at is a copy when the program's own line made it.
        if let Some(c) = own_copy(&lw) {
            let key = |j: &J| (get_of(j, "file").cloned(), get_of(j, "line").cloned(), get_of(j, "thread").cloned());
            if !o.copies.first().is_some_and(|(b, p)| *b == 0 && key(p) == key(&c)) { o.copies.insert(0, (0, c)); }
        }
        Ok(o)
    }

    /// The leg of a number that several stores wrote to `addr`, the last of them `lw`, where they only brought it on in pieces: from where it was whole.
    fn leg_of_pieces(&mut self, lw: &J, addr: u64, held: Kept) -> Result<Option<Origin>, String> {
        let Some((n, k)) = position_of(lw) else { return Ok(None) };
        let Ok(Some(w)) = self.whole_before((n as usize, k + 1), addr, held) else { return Ok(None) };
        let (mut fewer, mut less) = (held, None);
        let Ok((before, parts)) = self.last_to(w.at, w.addr, held).and_then(|found| self.all_of(w.at, w.addr, found, &mut fewer, &mut less)) else { return Ok(None) };
        if fewer.bytes.len() != held.bytes.len() || self.holds(&before, held).is_err() { return Ok(None); }
        let load = self.chase_loc(w.pc);
        let load = if self.is_near(w.pc) { with_near(load) } else { load };
        let mut o = if get_of(&before, "found") == Some(&J::Bool(false)) {
            let point = Point { n: w.at.0, k: w.at.1, thread: w.thread, addr: w.addr, size: held.bytes.len() as u64, read: true };
            Origin { point: Some(point), ..Origin::at(w.addr, before) }
        } else if parts.is_some() { Origin { stopped: parts, ..Origin::at(w.addr, before) } } else { self.leg(before, w.addr, held)? };
        if o.load == J::Null { o.load = load; }
        o.seen.splice(0..0, w.seen);
        Ok(Some(o))
    }

    /// The chase of a value in a receive buffer, whose last write `lw` is a read of what the program itself sent: it starts at the sender's store, as it
    /// does after a copy on the receiver's side, and the read is its first crossing (one hop). `None` when `lw` is no such read, or the sender's last write
    /// is not a store.
    fn chase_received<'a>(&mut self, lw: &J, addr: u64, held: impl Into<Kept<'a>>) -> Option<Chase> {
        let held = held.into();
        use crate::explain::{get_str, get_u64};
        if get_str(lw, "kind") != Some("received") { return None; }
        let src = get_of(lw, "sent").and_then(|s| address_of(s, "source_address"))?;
        let before = get_of(lw, "sender_last_write")?;
        let (mut held, mut less) = (held, None);
        let (from, parts) = match self.across_send(lw.clone(), &mut held, &mut less) {
            Ok(asked) => asked,
            Err(why) => return Some(Chase::Origin(Origin { stopped: Some(why), less, ..Origin::at(addr, without(lw, "sender_last_write")) })),
        };
        let sl = get_of(&from, "sender_last_write").cloned()?;
        // A write that is no store is where the leg ends, as `lw` has it already, but not that only some of the bytes were asked about.
        if get_str(&sl, "kind") != Some("store") { return (sl != *before || less.is_some()).then(|| Chase::Origin(Origin { stopped: parts, less, ..Origin::at(addr, from) })); }
        let (n, k) = position_of(&sl).unwrap_or((1, 0));
        let th = get_u64(&sl, "thread").unwrap_or(0) as u32;
        let sender_copy = crate::explain::own_copy(&sl);
        let entry = J::Obj(vec![("address", hex(addr)), ("load", J::Null), ("last_write", without(&from, "sender_last_write"))]);
        if parts.is_some() { return Some(Chase::Origin(Origin { via: vec![entry], stopped: parts, less, ..Origin::at(src, sl) })); }
        Some(match self.chase_value(n as usize, k, th, src, held, 1) {
            Chase::Origin(mut o) => {
                o.less = o.less.or(less);
                o.via.insert(0, entry);
                o.seen.splice(0..0, sent_from(lw));
                for c in &mut o.copies { c.0 += 1; }
                if let Some(c) = sender_copy { o.copies.insert(0, (1, c)); }
                Chase::Origin(o)
            }
            Chase::Computed { by, point, .. } => Chase::Origin(Origin { via: vec![entry], less: held.less(point.size).or(less), point: Some(point), ..Origin::at(src, with_computed(sl, by.as_ref())) }),
            Chase::Stuck(why) => Chase::Origin(Origin { stopped: Some(why), less, ..Origin::at(addr, from) }),
            bug @ Chase::Bug(_) => bug,
        })
    }

    /// M65 D9: the sender-side half of a relay: `rl` is a `received` report that has `sent` but no `sender_last_write`
    /// (its search was the nested one). Search back from before its send for the bytes where the sender had them, and
    /// return `rl` with the answer in `sender_last_write`. Leaves the cursor where the search left it.
    fn relay(&mut self, rl: &J, size: u64) -> Result<J, String> {
        let sent = get_of(rl, "sent").ok_or("a received report without its send")?;
        let nw = match get_of(sent, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), _] => n as usize, _ => 0 }, _ => 0 };
        let source = crate::explain::get_str(sent, "source_address").and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
            .ok_or("a send without its source address")?;
        let size = if check_watch_len(size).is_ok() && sent_together(sent, size) { size } else { 1 };
        self.budget.borrow().may_search()?;
        self.park_before_event(nw)?;
        let was = std::mem::replace(&mut self.nested, true);
        let found = self.cmd_last_write(&Operand::Addr(source), Some(size), &mut std::io::sink());
        self.nested = was;
        let sender = J::Obj(overlay(self.state_fields(), found?));
        Ok(J::Obj(overlay(match rl { J::Obj(v) => v.clone(), _ => Vec::new() }, vec![("sender_last_write", sender)])))
    }

    /// M62 T3: how the run ended, and for each of its first 3 panics the program's own frame, the left operand of a
    /// failing `assert_eq!` and the last write to it. Never fails for want of an operand: what it could not do it says.
    pub(crate) fn cmd_explain<W: Write>(&mut self, out: &mut W) -> Result<Vec<(&'static str, J)>, String> { self.within_budget(|s| s.explain_within_budget(out)) }

    /// M69: the number at an address, as it is at the cursor, explained as the operand of an assert is; from the start of the recording, as it is at the
    /// end. The cursor stays where it was.
    pub(crate) fn cmd_explain_at<W: Write>(&mut self, op: &Operand, of: &Result<String, u64>, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        use crate::explain::primitive_size;
        let back = (self.n, self.k, self.phase);
        let (addr, size) = self.last_write_target(op, Some(of.as_ref().map_or_else(|&size| size, |t| primitive_size(t).unwrap_or(8))))?;
        if addr % size != 0 { return Err(format!("{addr:#x} must be {size}-byte aligned")); }
        if (self.n, self.k) == (1, 0) {
            let (bps, ws) = (std::mem::take(&mut self.breakpoints), std::mem::take(&mut self.watches));
            let ended = self.to_the_end();
            (self.breakpoints, self.watches) = (bps, ws);
            ended?;
            line(out, format_args!("at the start of the recording: explaining what it holds at the end"))?;
        }
        let (at, thread) = ((self.n as u64, self.k), self.sess().current_thread());
        let bytes = self.sess().read_mem(addr, size as usize).ok_or_else(|| format!("{addr:#x} is not readable here ({size} bytes)"))?;
        let explained = self.within_budget(|s| {
            s.budget.borrow_mut().pause();
            let ty = of.clone().unwrap_or_else(|size| format!("u{}", 8 * size));
            let followed = Followed::operand(&ty, bytes.clone(), None);
            // Of a number that only its size is known of, the other reading is said too where it has its highest bit.
            let followed = if of.is_ok() { followed } else { followed.untold() };
            let shown = followed.said().to_string();
            line(out, format_args!("retrace: {shown} is the {} at {addr:#x}, at ({}, {})", if of.is_ok() { ty.clone() } else if size == 1 { "byte".into() } else { format!("number in the {size} bytes") }, at.0, at.1))?;
            let told = s.follow(Subject { name: "it", at, thread: Some(thread), addr, size, ty: &ty, followed: Some(followed), message: None, typed: Some(size), guessed: false, known: true, tag: false, own: None }, &[], &mut true, out)?;
            let missing = match told.further { Some(missing) => missing, None => s.missing_lines_at(told.answer.0, told.answer.1)? };
            say_once(out, &mut BTreeSet::new(), missing)?;
            for n in &told.notes { line(out, format_args!("retrace:   note: {n}"))?; }
            let ask = told.ask.unwrap_or_else(|| ask_for(&s.trace.display().to_string(), at.0, at.1));
            line(out, format_args!("retrace:   ask: {ask}"))?;
            let mut v = vec![("address", hex(addr)), ("size", J::UInt(size)), ("type", of.clone().map_or(J::Null, J::Str)), ("value", J::Str(shown))];
            v.extend(said_only(told.fields, &told.stores));
            v.extend([("ask", J::Str(ask)), ("notes", J::Arr(told.notes.into_iter().map(J::Str).collect()))]);
            Ok(v)
        });
        self.recover(back)?;
        explained
    }

    /// What `ask` gives, whose searches together may take as many steps as one `explain` may.
    fn within_budget<T>(&mut self, ask: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        *self.budget.borrow_mut() = Budget::explain();
        self.near.set(false);
        self.beside_searches.set(0);
        self.named.clear();
        let explained = ask(self);
        // The answer is out: what is asked for the tests has a budget of its own.
        if explained.is_ok() && !self.named.is_empty() {
            *self.budget.borrow_mut() = Budget::explain();
            self.budget.borrow_mut().begin();
            crate::slice::may_go_back(EXPLAIN_BACK);
            self.ask_what_was_named();
        }
        *self.budget.borrow_mut() = Budget::unlimited();
        crate::slice::may_go_back(u64::MAX);
        self.pins.clear();
        explained
    }

    /// The chase of one value: its last write, and back from there, with the lines and the fields that say so.
    fn follow<W: Write>(&mut self, of: Subject, threads: &[u32], listed: &mut bool, out: &mut W) -> Result<Told, String> {
        use crate::explain::{frame_loc, get, get_str, get_u64};
        let Subject { name, at: (n, k), thread: panic_thread, addr: faddr, size, ty: t, followed, message, typed, guessed, known, tag, own } = of;
        let trace = self.trace.display().to_string();
        let ask_of = |n: u64, k: u64| ask_for(&trace, n, k);
        let mut told = Told { fields: Vec::new(), stores: Vec::new(), answer: ((n, k), panic_thread), further: None, ask: None, notes: Vec::new() };
        let found = self.cmd_goto(n as usize, k, &mut std::io::sink()).and_then(|()| {
            let followed = followed.unwrap_or_else(|| {
                let of = Followed::operand(t, self.sess().read_mem_prefix(faddr, size as usize), message);
                let of = of.of_a_type_of(typed);
                if guessed { of.of_any_width() } else { of }
            });
            let extra = self.cmd_last_write(&Operand::Addr(faddr), Some(size), &mut std::io::sink())?;
            let lw = J::Obj(overlay(self.state_fields(), extra));
            self.holds(&lw, followed.bytes()).map(|()| (lw, followed))
        });
        // That was the panic's own question; what is done from here on is its chase, which is counted.
        self.budget.borrow_mut().begin();
        match found {
            Ok((lw, mut followed)) => {
                let as_own = get(&lw, "kind") == Some(&J::Str("store".into())) && own.is_some_and(|o|
                    get(o, "function") == get(&lw, "function") && get(o, "function").is_some_and(|f| *f != J::Null)
                    && get(o, "file") == get(&lw, "file") && get(o, "line") == get(&lw, "line"));
                // Without line information every store of the assert's function is as its own, and nothing says which its line made.
                let temporary = as_own && own.and_then(frame_loc).is_some();
                let (sn, sk) = pos_of(&lw);
                let stored = get(&lw, "found") == Some(&J::Bool(true)) && get_str(&lw, "kind") == Some("store");
                // A store's value is followed back to the memory it was copied or read from.
                // One that wrote only a part of a number, where the type says how wide that is, is named with the store of the rest.
                                                // Where only the value says how wide it is, the store that wrote it can have written more of it.
                if guessed && stored { followed = self.as_stored(followed, (sn as usize, sk), get_u64(&lw, "thread").unwrap_or(0) as u32, faddr)?; }
                let part = if known { self.wrote_some((n as usize, k), &lw, faddr, followed.bytes()).unwrap_or(None) } else { None };
                let in_parts = part.and_then(|part| self.in_parts(lw.clone(), part, faddr, followed.bytes()).unwrap_or(None));
                let parted = in_parts.is_some();
                let lw = in_parts.unwrap_or(lw);
                let mut chase = if parted { Some(self.leg_of_pieces(&lw, faddr, followed.bytes())?.map_or_else(|| Chase::Stuck(IN_PARTS.into()), Chase::Origin)) } else if stored { Some(self.chase_value(sn as usize, sk, get_u64(&lw, "thread").unwrap_or(0) as u32, faddr, followed.bytes(), 0)) } else { None };
                // The operand is itself in a receive buffer.
                if !stored && !parted { chase = self.chase_received(&lw, faddr, followed.bytes()); }
                if let Some(Chase::Bug(e)) = &chase { return Err(e.clone()); }
                match &chase {
                    Some(Chase::Origin(o)) => followed.only(o.less),
                    Some(Chase::Computed { point, .. }) => followed.only(Some(Less::Whole(point.size))),
                    _ => {}
                }
                let tyname = if tag { String::new() } else if matches!(chase, Some(Chase::Origin(_))) { followed.ty.clone() } else { t.to_string() };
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
                        let copies = whose_lines(copies, &o.last_write);
                        let own_first = copies.first().is_some_and(|(n0, c)| *n0 == 0 && get(c, "position") == get(&lw, "position"));
                        if own_first {
                            print_copy(out, &copies[0].1, &self.near)?;
                            if get(&copies[0].1, "store").is_some() { told.stores.push(store_key(&lw)); }
                        }
                        if load_shown == J::Null { line(out, format_args!("retrace:   {name} came from {at:#x}"))?; }
                        else { line(out, format_args!("retrace:   {name} came from {at:#x} (read in {})", loc_text(&load_shown)))?; }
                        say_near(out, is_near(&load_shown), &self.near)?;
                        let (wn, wk) = pos_of(&o.last_write);
                        // The crossings and the copies, in the order the chase met them.
                        let rest = &copies[usize::from(own_first)..];
                        for j in 0..=o.via.len() {
                            for (_, c) in rest.iter().filter(|(b, _)| *b == j) { print_copy(out, c, &self.near)?; }
                            if let Some(r) = o.via.get(j).and_then(|v| get(v, "last_write")) { print_received(out, r)?; }
                        }
                        if get(&o.last_write, "found") == Some(&J::Bool(true)) {
                            told.answer = ((wn, wk), thread_of(&o.last_write));
                            print_writer(out, &o.last_write, &tyname, (wn, wk), &self.near)?;
                            said_by(&o.last_write, &mut told.stores);
                            let children = self.children().to_vec();
                            children_after_read(out, &o.last_write, &children, threads, &trace, listed)?;
                            told.ask = Some(ask_of(wn, wk));
                        } else {
                            line(out, format_args!("retrace:   no earlier write to it: it holds what it held when the program started"))?;
                        }
                        if let Some(why) = o.stopped.as_ref().filter(|why| says_why(why, &o.last_write)) {
                            line(out, format_args!("retrace:   could not follow it further: {why}"))?;
                        }
                        // The bytes came from another recorded program, or were computed: the chase goes on in its recording, and back, and
                        // with what they were computed from.
                        let went = if o.goes_on() && !tag { Some(go_on(self, (n as usize, k), &o, followed, out)?).filter(|w| !w.is_empty()) } else { None };
                        if let Some(w) = &went { w.said_by(&mut told.stores); }
                        told.further = went.as_ref().filter(|w| w.ask.is_some()).map(|w| w.missing.clone());
                        if let Some(a) = went.as_ref().and_then(Went::ask) { told.ask = Some(a); }
                        told.fields.push(("temporary", J::Bool(temporary)));
                        told.fields.push(("origin", origin_json(hex(at), o, copies, went)));
                        told.fields.push(("last_write", lw));
                    }
                    Some(Chase::Computed { pos, by, point }) if as_own => {
                        let loc = by.as_ref().map(Computed::known);
                        if let Some(loc) = &loc {
                            line(out, format_args!("retrace:   {name} was computed in {}: ask: {}", loc_text(loc), ask_of(pos.0, pos.1)))?;
                            say_near(out, is_near(loc), &self.near)?;
                        }
                        told.fields.push(("temporary", J::Bool(temporary)));
                        let first = Origin { point: Some(point), ..Origin::at(faddr, lw.clone()) };
                        told.answer = (pos, panic_thread);
                        let went = if tag { Went::default() } else { go_on(self, (n as usize, k), &first, followed, out)? };
                        went.said_by(&mut told.stores);
                        told.further = went.ask.is_some().then(|| went.missing.clone());
                        if let Some(a) = went.ask() { told.ask = Some(a); }
                        let mut origin: Vec<(&'static str, J)> = loc.map(|loc| ("computed", loc)).into_iter().collect();
                        if !went.is_empty() { if let J::Obj(v) = origin_json(hex(faddr), first, vec![], Some(went)) { origin.extend(v); } }
                        told.fields.push(("origin", J::Obj(origin)));
                        told.fields.push(("last_write", lw));
                    }
                    other => {
                        let lw = match &other {
                            Some(Chase::Computed { by, .. }) if !temporary => with_computed(lw, by.as_ref()),
                            _ => lw,
                        };
                        if temporary {
                            // Whether it was computed there or copied from another place is not known where the chase stopped.
                            let loc = own.and_then(frame_loc).unwrap_or_default();
                            line(out, format_args!("retrace:   {name} is a value that the assert line itself stored ({loc}): ask: {}", ask_of(sn, sk)))?;
                        } else if get(&lw, "found") == Some(&J::Bool(true)) {
                            told.answer = ((sn, sk), thread_of(&lw));
                            print_writer(out, &lw, &tyname, (sn, sk), &self.near)?;
                            said_by(&lw, &mut told.stores);
                            let children = self.children().to_vec();
                            children_after_read(out, &lw, &children, threads, &trace, listed)?;
                            told.ask = Some(ask_of(sn, sk));
                        } else {
                            line(out, format_args!("retrace:   no earlier write to it: it holds what it held when the program started"))?;
                        }
                        let direct = other.is_none() && !temporary && crossing_of(&lw).is_some();
                        let point = match &other { Some(Chase::Computed { point, .. }) => Some(*point), _ => None };
                        if let Some(Chase::Stuck(why)) = other {
                            if temporary || says_why(&why, &lw) { line(out, format_args!("retrace:   could not follow it further: {why}"))?; }
                        }
                        // The operand is in the buffer a read of another recorded program's bytes filled, and the chase starts at the
                        // crossing; or the store that is its last write is of a value that was computed.
                        let crossed = if direct || point.is_some() && !tag {
                            let first = Origin { point, ..Origin::at(faddr, lw.clone()) };
                            let went = go_on(self, (n as usize, k), &first, followed, out)?;
                            went.said_by(&mut told.stores);
                            told.further = went.ask.is_some().then(|| went.missing.clone());
                            if let Some(a) = went.ask() { told.ask = Some(a); }
                            (!went.is_empty()).then(|| origin_json(hex(faddr), first, vec![], Some(went)))
                        } else { None };
                        told.fields.push(("temporary", J::Bool(temporary)));
                        if let Some(origin) = crossed { told.fields.push(("origin", origin)); }
                        told.fields.push(("last_write", lw));
                    }
                }
            }
            Err(e) => {
                line(out, format_args!("retrace:   could not find the last write: {e}"))?;
                told.notes.push(format!("last-write: {e}"));
            }
        }
        Ok(told)
    }

    fn explain_within_budget<W: Write>(&mut self, out: &mut W) -> Result<Vec<(&'static str, J)>, String> {
        use crate::explain::{frame_text, get, get_str, get_u64, own_frame, pair_messages, panic_blocks, primitive_size};
        // Without the children, which take long to summarise: they are asked for below, after the lines that do not need them.
        let summary = self.summary_of_the_run(&mut std::io::sink())?;
        let field = |k: &str| summary.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone());
        let ending = field("ending").unwrap_or(J::Null);
        // M66 (D9): a recording without an ending has `ended` in its summary, and no crash or exit to explain.
        let no_ending = field("ended").and_then(|j| crate::ending::Ended::from_json(&j));
        let panics = match field("panics") { Some(J::Arr(p)) => p, _ => Vec::new() };
        let own_locs: Vec<Option<(String, u64)>> = panics.iter().take(EXPLAIN_PANIC_CAP).map(|p| {
            let frames = get(p, "frames").cloned().unwrap_or(J::Null);
            let J::Arr(fs) = &frames else { return None };
            let f = fs.get(own_frame(&frames)?)?;
            Some((get_str(f, "file")?.to_string(), get_u64(f, "line")?))
        }).collect();
        // From all that the program printed: where several tests fail at one line, which message is whose goes by their order.
        let messages = pair_messages(&panic_blocks(&std::mem::take(&mut self.printed)), &own_locs);
        let threads: Vec<u32> = panics.iter().take(EXPLAIN_PANIC_CAP).filter_map(|p| get_u64(p, "thread")).map(|t| t as u32).collect();
        let mut children_listed = false;
        let trace = self.trace.display().to_string();
        let ask_of = |n: u64, k: u64| ask_for(&trace, n, k);

        let kind = if no_ending.is_some() { "ended".to_string() } else { get_str(&ending, "kind").unwrap_or("exit").to_string() };
        let ended = match kind.as_str() {
            "ended" => no_ending.as_ref().map(|e| e.how()).unwrap_or_default(),
            "exit" => format!("exited with {}", get_u64(&ending, "code").unwrap_or(0)),
            "crash" => format!("killed by {}, fault at {}", get_str(&ending, "signal").unwrap_or("a signal"), get_str(&ending, "fault_address").unwrap_or("?")),
            _ => format!("killed by {}", get_str(&ending, "signal").unwrap_or("a signal")),
        };
        line(out, format_args!("retrace: ended: {ended}"))?;
        let mut ask = format!("retrace debug {trace} --script 'summary'");
        // The sentences saying how to get a program's lines that have been said: once each.
        let mut said: BTreeSet<String> = BTreeSet::new();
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
            say_once(out, &mut said, self.missing_lines_at((n, k), Some(t as u32))?)?;
        }

        for (pi, p) in panics.iter().take(EXPLAIN_PANIC_CAP).enumerate() {
            let t = get_u64(p, "thread").unwrap_or(0);
            let (n, k) = pos_of(p);
            self.budget.borrow_mut().pause();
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
            // Where this panic's answer is, for the lines it may be missing; `further` is the sentence for an answer the chase found beyond it.
            let panic_thread = Some(t as u32);
            let mut answer = ((n, k), panic_thread);
            let mut further: Option<Option<String>> = None;

            // The left operand of a failing assert_eq!/assert_ne!.
            let side = |side: &str| get(p, "assert").and_then(|a| get_str(a, side)).and_then(|l| u64::from_str_radix(l.trim_start_matches("0x"), 16).ok());
            let (left, right) = (side("left"), side("right"));
            let start = assert_failed_start(&frames);
            let listed = match start {
                Some(start) if left.is_some() || self.unconfirmed.get(pi).is_some_and(Option::is_some) => self.assert_left_type(start),
                Some(_) => Err("the assert's operands were not found".to_string()),
                None => Err("the panic's backtrace has no assert_failed frame".to_string()),
            };
            // An address nothing vouches for is left's where the message confirms it.
            let left = left.or_else(|| self.confirmed_left(pi, (n as usize, k), &listed, &frames, messages.get(pi).and_then(Option::as_deref)));
            if let Some(addr) = left {
                let ty = listed.clone();
                let mut op = vec![("address", hex(addr))];
                // The stores whose lines the text prints: only they keep `store` and `line_shared` in the JSON.
                let mut said_stores: Vec<StoreKey> = Vec::new();
                let orig_ty = ty.clone();
                let mut ty = ty;
                let mut size = ty.as_ref().ok().and_then(|t| primitive_size(t));
                // No type in the debug info (an `assert_failed` shared from the standard library has none): an integer
                // is told by the value the assert printed. The smallest size that holds it is the safe watch, since
                // any store to the whole variable covers those bytes.
                let mut from_value: Option<String> = None;
                let mut no_type = String::new();
                if let (Err(why), Some(v)) = (&ty, messages.get(pi).and_then(Option::as_ref).and_then(|m| crate::explain::left_value(m))) {
                    if self.cmd_goto(n as usize, k, &mut std::io::sink()).is_ok() {
                        let bytes = self.sess().read_mem_prefix(addr, 8);
                        if let Some((s, tn)) = crate::explain::integer_size(&v, &bytes) {
                            no_type = no_type_words(why);
                            (ty, size, from_value) = (Ok(tn.to_string()), Some(s), Some(v));
                        }
                    }
                }
                // Where neither gave a type, the instantiation's own name may.
                let mut orig_ty = orig_ty;
                if ty.is_err() {
                    if let Some(t) = assert_failed_name(&frames).and_then(crate::explain::left_type_of_name) {
                        (size, orig_ty, ty) = (primitive_size(&t), Ok(t.clone()), Ok(t));
                    }
                }
                // A string: its first byte that differs from the right side is the value followed.
                let mut faddr = addr;
                let mut string: Option<(u64, usize, usize, u8, bool)> = None;
                let mut string_note: Option<String> = None;
                let mut followed: Option<Followed> = None;
                // The address the panic passed does not hold what the message shows: nothing read from it is about left.
                let mut lost = false;
                if size.is_none() {
                    match self.string_operand(n as usize, k, addr, &orig_ty, messages.get(pi).and_then(Option::as_ref).map(String::as_str)) {
                        StrOp::Found { p, len, i, byte, equal, followed: f } => {
                            string = Some((p, len, i, byte, equal));
                            followed = Some(*f);
                            faddr = p + i as u64;
                            size = Some(1);
                            ty = Ok("u8".to_string());
                        }
                        StrOp::Missed(why) => string_note = Some(why),
                        StrOp::Lost(why) => { string_note = Some(why); lost = true; }
                        StrOp::No => {}
                    }
                }
                // A value of a type that is no number and no text, or a text that is the start of the other: the first place where the two differ.
                let mut message = messages.get(pi).and_then(Option::as_deref).map(str::to_string);
                let mut name = "left".to_string();
                let mut place = None;
                if let (None, false, Some(start), Some(right)) = (size, lost, start, right) {
                    match self.place_that_differs((n as usize, k), start, (addr, right), message.as_deref()) { Ok(found) => place = found, Err(why) => if orig_ty.is_ok() { notes.push(format!("the operand's fields: {why}")); } }
                }
                if let Some(at) = &place {
                    string_note = None;
                    name += &at.path;
                    faddr = at.addr;
                    let (of, is, other) = match &at.what {
                        What::Value { ty: of, left, right } => {
                            let shown = |bytes: &[u8]| crate::explain::decode_value(bytes, of).unwrap_or_else(|| wide_text(bytes, of));
                            (of.clone(), shown(left), shown(right))
                        }
                        What::Text { left, right, i } => {
                            string = Some((at.addr - *i as u64, left.len(), *i, left[*i], false));
                            followed = Some(Followed::text(left, right, *i, at.addr));
                            ("u8".into(), String::new(), String::new())
                        }
                        What::Variant { left, right } => (format!("u{}", 8 * at.size), left.clone(), right.clone()),
                        What::Length { left, right, .. } => ("usize".into(), left.to_string(), right.to_string()),
                    };
                    size = primitive_size(&of).filter(|&bytes| bytes == at.size);
                    message = Some(format!("left: {is}\nright: {other}"));
                    // What the panic passed, and where in it the two differ.
                    match &orig_ty { Ok(t) => line(out, format_args!("retrace:   left is a value of type {t} at {addr:#x}"))?, Err(_) => line(out, format_args!("retrace:   left is a value at {addr:#x}"))? }
                    let differs = match &at.what {
                        What::Text { .. } => name.clone(),
                        What::Length { text, .. } => format!("{name}: {is} {}, where right has {other}", match (text, is.as_str()) { (true, "1") => "byte", (true, _) => "bytes", (false, "1") => "element", (false, _) => "elements" }),
                        _ => format!("{name}: {is}, where right has {other}"),
                    };
                    line(out, format_args!("retrace:   it differs from right at {differs}"))?;
                    op.push(("place", J::Obj(vec![("path", J::Str(name.clone())), ("address", hex(at.addr)), ("size", J::UInt(at.size)),
                        ("kind", J::Str(match &at.what { What::Value { .. } => "value", What::Text { .. } => "text", What::Variant { .. } => "variant", What::Length { .. } => "length" }.into())),
                        ("type", if matches!(at.what, What::Value { .. }) { J::Str(of.clone()) } else { J::Null }),
                        ("left", match &at.what { What::Text { left, .. } => J::Str(String::from_utf8_lossy(left).into_owned()), _ => J::Str(is) }),
                        ("right", match &at.what { What::Text { right, .. } => J::Str(String::from_utf8_lossy(right).into_owned()), _ => J::Str(other) })])));
                    ty = Ok(of);
                }
                // The number that says which variant it is is none of the program's: it is not shown, and nothing is said to have calculated it.
                let tag = matches!(&place, Some(at) if matches!(at.what, What::Variant { .. }));
                if let Some(why) = string_note { notes.push(why); }
                // Compared only where the message shows the value exactly; a value found by the message itself was compared already.
                if let (Ok(t), Some(size), None, None, None) = (&ty, size, &string, &from_value, &place) {
                    if let Some(shown) = messages.get(pi).and_then(Option::as_deref).and_then(crate::explain::shown_left) {
                        // A position that cannot be reached leaves the value uncompared, so it is not followed.
                        lost = self.cmd_goto(n as usize, k, &mut std::io::sink()).map_or(true, |()| {
                            let bytes = self.sess().read_mem_prefix(addr, size as usize);
                            bytes.len() < size as usize || crate::explain::shows(&bytes, t, shown) == Some(false)
                        });
                    }
                }
                if lost {
                    op = not_found(out, &orig_ty)?;
                } else { match (&ty, size) {
                    (Ok(t), Some(size)) => {
                        if let Some((p, len, i, byte, equal)) = string {
                            let shown = if byte.is_ascii() { format!("{:?}", byte as char) } else { format!("{byte:#04x}") };
                            op.push(("type", match &orig_ty { Ok(t) => J::Str(t.clone()), Err(_) => J::Null }));
                            op.push(("size", J::UInt(1)));
                            op.push(("string", J::Obj(vec![("address", hex(addr)), ("len", J::UInt(len as u64)), ("byte_index", J::UInt(i as u64)), ("byte_address", hex(p + i as u64))])));
                            line(out, format_args!("retrace:   {name} is a string of {len} bytes at {p:#x}; following byte {i} ({shown}), {}", if equal { "the strings are equal" } else { "the first that differs from right" }))?;
                        } else if let Some(v) = &from_value {
                            op.push(("type", J::Null));
                            op.push(("size", J::UInt(size)));
                            op.push(("size_from", J::Str("value".into())));
                            line(out, format_args!("retrace:   left is an integer at {addr:#x} ({no_type}; watching the {} that {} {v})", if size == 1 { "byte" } else { "bytes" }, if size == 1 { "holds" } else { "hold" }))?;
                        } else {
                            op.push(("type", J::Str(if place.is_some() { orig_ty.clone().unwrap_or_else(|_| t.clone()) } else { t.clone() })));
                            op.push(("size", J::UInt(size)));
                            match place.as_ref().map(|at| &at.what) {
                                Some(What::Variant { .. }) => line(out, format_args!("retrace:   following the {} at {faddr:#x} that {} which it is", if size == 1 { "byte".into() } else { format!("{size} bytes") }, if size == 1 { "says" } else { "say" }))?,
                                Some(What::Length { .. }) => line(out, format_args!("retrace:   following the length, {size} bytes at {faddr:#x}"))?,
                                _ => line(out, format_args!("retrace:   {name} is a value of type {t} at {faddr:#x} ({size} bytes)"))?,
                            }
                        }
                        let typed = if place.is_some() { Some(t.clone()) } else { assert_failed_name(&frames).and_then(crate::explain::left_type_of_name) }.and_then(|t| primitive_size(&t));
                        let told = self.follow(Subject { name: &name, at: (n, k), thread: panic_thread, addr: faddr, size, ty: t, followed, message: message.as_deref(), typed,
                            guessed: from_value.is_some(), known: from_value.is_none() && string.is_none(), tag, own: own.as_ref() }, &threads, &mut children_listed, out)?;
                        op.extend(told.fields);
                        said_stores = told.stores;
                        (answer, further) = (told.answer, told.further);
                        notes.extend(told.notes);
                        if let (0, Some(a)) = (pi, told.ask) { ask = a; }
                    }
                    (Ok(t), None) => {
                        op.push(("type", J::Str(orig_ty.clone().unwrap_or_else(|_| t.clone()))));
                        let how = if place.is_some() { "a part of it with last-write <address> <size>, 8 bytes at the most" } else { "one of its fields with last-write <field address> <size>" };
                        line(out, format_args!("retrace:   {name} is a value of type {t} at {faddr:#x}: watch {how}"))?;
                    }
                    (Err(why), _) => {
                        op.push(("type", J::Null));
                        line(out, format_args!("retrace:   left is a value of unknown type at {addr:#x}: watch one of its fields with last-write <field address> <size>"))?;
                        notes.push(format!("the operand's type: {why}"));
                    }
                } }
                jp.push(("operand", J::Obj(said_only(op, &said_stores))));
            } else if let Some(start) = start {
                // The type is in the debug info whether or not left was found.
                let ty = if listed.is_ok() { listed } else { self.assert_left_type(start) };
                jp.push(("operand", J::Obj(not_found(out, &ty)?)));
            }
            let missing = match further { Some(m) => m, None => self.missing_lines_at(answer.0, answer.1)? };
            say_once(out, &mut said, missing)?;
            jpanics.push(J::Obj(jp));
        }
        if panics.len() > EXPLAIN_PANIC_CAP {
            line(out, format_args!("retrace: {} more panics not explained: summary lists them", panics.len() - EXPLAIN_PANIC_CAP))?;
        }
        // A child that ended badly, unless the lines above already listed every child.
        let children = self.children().to_vec();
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

/// `function at file:line` of a `{function, file, line}` object, as much of it as there is, or `function near file:line` (`explain::is_near`).
fn loc_text(j: &J) -> String {
    let f = crate::explain::get_str(j, "function").unwrap_or("an unknown function");
    format!("{f}{}", at_or_near(j).unwrap_or_default())
}

/// M65 D9: the line saying a `received` last write's bytes came through a send inside the program.
fn print_received<W: Write>(out: &mut W, lw: &J) -> Result<(), String> {
    use crate::explain::{get, get_str, get_u64};
    let Some(sent) = get(lw, "sent") else { return Ok(()) };
    let call = get(sent, "syscall");
    let name = call.and_then(|s| get_str(s, "name")).unwrap_or("a send");
    let num = call.and_then(|s| get_u64(s, "number")).map_or(String::new(), |n| format!(" ({n})"));
    let pos = match get(sent, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (0, 0) }, _ => (0, 0) };
    line(out, format_args!("retrace:   received from {name}{num} on thread {}, ({}, {})", get_u64(sent, "thread").unwrap_or(0), pos.0, pos.1))?;
    match follows_the_first(sent, get_u64(lw, "first_byte_of")) { Some(first) => line(out, format_args!("retrace:     {first}")), None => Ok(()) }
}

/// Which store a last write is: its position, and its recording when that is not the one the user opened.
type StoreKey = (Option<J>, Option<J>);

fn store_key(lw: &J) -> StoreKey { (get_of(lw, "position").cloned(), get_of(lw, "recording").cloned()) }

/// Add to `said` the store whose line `print_writer(lw)` prints: `lw` itself, or, behind a `received`, the sender's.
fn said_by(lw: &J, said: &mut Vec<StoreKey>) {
    match crate::explain::get_str(lw, "kind") {
        Some("store") => said.push(store_key(lw)),
        Some("received") => if let Some(sl) = get_of(lw, "sender_last_write").filter(|sl| get_of(sl, "found") == Some(&J::Bool(true))) { said_by(sl, said) },
        _ => {}
    }
}

/// `lw`, a last write in `explain`'s JSON, without `store` and `line_shared` where the text does not say them: in it, in its `sender_last_write` and in its
/// `rest`, which is said with it, for every store that is not one of `said`.
fn unsaid(lw: J, said: &[StoreKey]) -> J {
    let keep = said.contains(&store_key(&lw));
    let J::Obj(v) = lw else { return lw };
    J::Obj(v.into_iter().filter(|(k, _)| keep || !matches!(*k, "store" | "line_shared"))
        .map(|(k, x)| if k == "sender_last_write" || k == "rest" && !keep { (k, unsaid(x, said)) } else { (k, x) }).collect())
}

/// The fields of the JSON's `operand`, with `unsaid` applied to its `last_write` and to its `origin`'s.
fn said_only(op: Vec<(&'static str, J)>, said: &[StoreKey]) -> Vec<(&'static str, J)> {
    op.into_iter().map(|(k, v)| match (k, v) {
        ("last_write", lw) => (k, unsaid(lw, said)),
        ("origin", J::Obj(origin)) => (k, J::Obj(origin.into_iter().map(|(k, v)| if k == "last_write" { (k, unsaid(v, said)) } else { (k, v) }).collect())),
        (_, v) => (k, v),
    }).collect()
}

/// Where the last write `lw` is that of some of the bytes that the number was read with, and a later one wrote the others: how many (`writer::of_the_low`).
fn low_of(lw: &J) -> String {
    match (crate::explain::get_u64(lw, "low_bytes"), crate::explain::get_u64(lw, "read_bytes")) {
        (Some(1), Some(read)) => format!(", to the low byte of the {read} it was read with"),
        (Some(low), Some(read)) => format!(", to the low {low} of the {read} bytes it was read with"),
        _ => String::new(),
    }
}

/// Where the store `lw` is: its function, and its line where that is known.
fn stored_at(lw: &J) -> String {
    use crate::explain::{frame_text, get, get_str};
    let wf = match get(lw, "frames") { Some(J::Arr(fs)) => fs.first().cloned(), _ => None };
    match (get_str(lw, "function"), crate::explain::frame_loc(lw)) {
        (Some(f), Some(l)) => format!("{f} at {l}"),
        (Some(f), None) => f.to_string(),
        _ => wf.as_ref().map_or_else(|| "an unknown function".into(), frame_text),
    }
}

/// Under the last write `lw` of a number that was written in parts: what wrote the other bytes of it before.
fn print_rest<W: Write>(out: &mut W, lw: &J) -> Result<(), String> {
    use crate::explain::{get, get_str};
    let Some((words, rest)) = rest_of(lw) else { return Ok(()) };
    let by = match get_str(rest, "kind") {
        Some("store") => stored_at(rest),
        Some("another_program") => format!("another program, seen after {}", get(rest, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("a system call")),
        _ => format!("syscall {}", get(rest, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("a system call")),
    };
    let (n, k) = need_position(rest, "the last write to the rest of a number")?;
    line(out, format_args!("retrace:     {words} {by} on thread {}, ({n}, {k})", thread_of(rest).unwrap_or(0)))?;
    print_shared(out, rest)
}

/// The bits of a number that the last write `lw` is said to be of: `bits 0 to 2`.
fn which_bits(lw: &J) -> Option<String> {
    let Some(J::Arr(bits)) = get_of(lw, "bits") else { return None };
    match bits[..] {
        [J::UInt(first), J::UInt(last)] if first == last => Some(format!("bit {first}")),
        [J::UInt(first), J::UInt(last)] => Some(format!("bits {first} to {last}")),
        _ => None,
    }
}

/// `explain`'s lines for a found last write `lw`, at `(n, k)`: a store with its value and callers, or a system call.
/// `near`: whether what that word says was said (`say_near`).
pub(super) fn print_writer<W: Write>(out: &mut W, lw: &J, ty: &str, (sn, sk): (u64, u64), near: &Cell<bool>) -> Result<(), String> {
    use crate::explain::{bytes_of_hex, callers, decode_value, get, get_str, get_u64};
    let thread = get_u64(lw, "thread").unwrap_or(0);
    match get_str(lw, "kind") {
        Some("store") => {
            let at = stored_at(lw);
            line(out, format_args!("retrace:   last write: {at} on thread {thread}, ({sn}, {sk}){}{}", low_of(lw), part_of(lw)))?;
            print_rest(out, lw)?;
            let in_order = |mut bytes: Vec<u8>| { if writer::in_network_order(lw) { bytes.reverse(); } bytes };
            let dec = |key: &str| get_str(lw, key).and_then(bytes_of_hex).and_then(|b| decode_value(&in_order(b), ty));
            if let Some(after) = dec("value_after") {
                let before = dec("value_before").map_or(String::new(), |b| format!(" (before: {b})"));
                line(out, format_args!("retrace:     value after: {after}{before}"))?;
            }
            // Of some bits of a byte the bytes hold another number, so it is said which bits have this one.
            if let (Some(after), Some(which)) = (get_str(lw, "bits_after"), which_bits(lw)) {
                let before = get_str(lw, "bits_before").map_or(String::new(), |b| format!(" (before: {b})"));
                line(out, format_args!("retrace:     value after: {after} in {which}{before}"))?;
            }
            print_shared(out, lw)?;
            if let Some(c) = get(lw, "computed") {
                match (get_str(c, "function"), at_or_near(c)) {
                    (Some(func), at) => line(out, format_args!("retrace:     computed in {func}{}", at.unwrap_or_default()))?,
                    (None, Some(at)) => line(out, format_args!("retrace:     computed{at}"))?,
                    // The store's own function, at no line to go by, made a constant: the last write says all there is.
                    (None, None) => {}
                }
            }
            let fr = get(lw, "frames").cloned().unwrap_or(J::Null);
            for c in callers(&fr, EXPLAIN_CALLERS) { line(out, format_args!("retrace:     called from {c}"))?; }
            say_near(out, get(lw, "computed").is_some_and(is_near), near)?;
        }
        // M65 D9: the bytes came through a stream the program wrote: the send, then the sender's own last write.
        Some("received") => {
            print_received(out, lw)?;
            match get(lw, "sender_last_write") {
                Some(sl) if get(sl, "found") == Some(&J::Bool(true)) => {
                    let pos = match get(sl, "position") { Some(J::Arr(p)) => match p[..] { [J::UInt(n), J::UInt(k)] => (n, k), _ => (sn, sk) }, _ => (sn, sk) };
                    print_writer(out, sl, ty, pos, near)?;
                }
                Some(_) => line(out, format_args!("retrace:   no earlier write to the sent bytes: they held what they held when the program started"))?,
                None => {}
            }
        }
        Some("another_program") => {
            let name = get(lw, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("a system call");
            line(out, format_args!("retrace:   last write: another program changed the file, seen after {name} on thread {thread}, ({sn}, {sk}){}{}", low_of(lw), part_of(lw)))?;
            print_rest(out, lw)?;
        }
        _ => {
            let name = get(lw, "syscall").and_then(|s| get_str(s, "name")).unwrap_or("a system call");
            line(out, format_args!("retrace:   last write: syscall {name} on thread {thread}, ({sn}, {sk}){}{}", low_of(lw), part_of(lw)))?;
            print_rest(out, lw)?;
            // M66: a read of another program's bytes says over which connection, at which offset, and in whose recording.
            if let Some(r) = get(lw, "received").filter(|r| get(r, "outside") == Some(&J::Bool(true))) {
                line(out, format_args!("retrace:   {}", outside_line(r)))?;
            }
        }
    }
    Ok(())
}

/// The most checkpoints a debugger keeps for its windows: one where a window starts and one for each length it may grow to.
const PINS: usize = 3;
/// The longest a window grows: at about 280 bytes a step, 150 MB.
const WINDOW_MAX: u64 = 524_288;
/// How much longer a window is made each time it has to grow.
const WINDOW_GROWTH: u64 = 8;
/// The instructions the chases of one whole `explain` may step, shared by its panics, its crossings and its arithmetic. They run inside the guest
/// (`retrace-box`'s `faststep.rs`), 24,000,000 a second on an M4 Pro, so this is 12 s of them, and twice that on a busy Mac. Nothing here may read a
/// clock, so this is how all the chases of one `explain` end in time.
const EXPLAIN_BUDGET: u64 = 300_000_000;
/// The steps that the walks back of one whole `explain` may go, all together, which are no steps of the program and are not in `EXPLAIN_BUDGET`: a checksum over 3,200 numbers needs 250,000, and a
/// loop over 60,000 of which a byte goes on 500,000,000. A walk goes 1,500,000 a second. Of the programs without a long loop that are known, not optimised, one needs 22,400,000 (`sizes`: a
/// number of a text, which C shifts). Another needs 45,300,000 (`hostpart`: one byte of an address that a text gave) and is not followed to its end, as one with a long loop would keep its user waiting twice as long.
const EXPLAIN_BACK: u64 = 25_000_000;

/// The same, which `RETRACE_EXPLAIN_BACK` sets for the tests, in a build with debug assertions.
fn explain_back() -> u64 {
    #[cfg(debug_assertions)]
    if let Some(steps) = std::env::var_os("RETRACE_EXPLAIN_BACK") { return steps.to_str().and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("RETRACE_EXPLAIN_BACK is not a number of steps: {steps:?}")); }
    EXPLAIN_BACK
}

/// What the chase of each panic has of them at the least: twice what one of an ordinary program needs.
const BACK_LEAST: u64 = 2_000_000;

/// Why the chase stops where they are used up.
pub(super) const TOO_MANY: &str = "it was computed in too many steps";

/// How every refusal of the budget starts, which is how a stop it made is told from the others.
const TOO_FAR: &str = "too far into the run";

fn too_far(needed: u64) -> String { format!("{TOO_FAR} ({needed} instructions)") }

/// Where the windows that end at step `k` of a landmark start, from the first: the window `explain` looks at, and those it grows into.
fn window_starts(k: u64) -> impl Iterator<Item = u64> {
    std::iter::successors(Some(CHASE_WINDOW), |&len| (len < WINDOW_MAX).then(|| (len * WINDOW_GROWTH).min(WINDOW_MAX))).map(move |len| k.saturating_sub(len))
}

/// Where the window that ends at `k` and starts at `k0` starts once it has grown. `None` when it cannot: it starts its landmark, or is the longest.
fn grown(k: u64, k0: u64) -> Option<u64> { window_starts(k).find(|&from| from < k0) }

/// What one `explain` has stepped and may still step. Each panic has its own question, which is its seek, the reading of its operand and the
/// operand's `last-write`, and that is neither counted nor refused. Every instruction single-stepped for a chase is counted, whoever steps it, and a
/// second time when it is stepped a second time, because that takes the time again. Outside an `explain` there is no limit, so that `last-write` alone
/// has none.
///
/// Not counted, because each is one instruction or ends the command: the step off a breakpoint that `reverse-continue`'s and `continue`'s runs make,
/// and the steps of a seek or a search that fails.
///
/// In a build with debug assertions, `RETRACE_EXPLAIN_STEPS` sets the budget of an `explain`, for the tests. A release build ignores it.
pub(crate) struct Budget {
    left: u64,
    spent: u64,
    counting: bool,
    /// The steps that the walks back may still go (`go_on`).
    back: u64,
}

impl Budget {
    pub(crate) fn unlimited() -> Budget { Budget::of(u64::MAX) }

    pub(crate) fn explain() -> Budget {
        #[cfg(debug_assertions)]
        if let Some(steps) = std::env::var_os("RETRACE_EXPLAIN_STEPS") {
            let steps = steps.to_str().and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("RETRACE_EXPLAIN_STEPS is not a number of instructions: {steps:?}"));
            return Budget { back: explain_back(), ..Budget::of(steps) };
        }
        Budget { back: explain_back(), ..Budget::of(EXPLAIN_BUDGET) }
    }

    /// For what is asked beside a chain, counted from the start: about half a second. No chain ends earlier for it.
    pub(crate) fn beside() -> Budget { Budget { counting: true, ..Budget::of(250_000) } }

    fn of(total: u64) -> Budget { Budget { left: total, spent: 0, counting: false, back: u64::MAX } }

    /// Count from here on: a panic's own question is answered, and what follows is its chase.
    pub(crate) fn begin(&mut self) { self.counting = true; }

    /// Count and refuse nothing until `begin`: a panic's own question is made always.
    pub(crate) fn pause(&mut self) { self.counting = false; }

    /// Count `insns` that were stepped.
    pub(crate) fn charge(&mut self, insns: u64) {
        if !self.counting { return; }
        self.left = self.left.saturating_sub(insns);
        self.spent = self.spent.saturating_add(insns);
    }

    /// Whether a search may be made. What it will step is not known, so it is refused only when nothing is left.
    pub(crate) fn may_search(&self) -> Result<(), String> {
        if self.counting && self.left == 0 { Err(too_far(self.spent)) } else { Ok(()) }
    }

    /// Whether a window, or its growth, that will step `need` instructions may be made. Its steps are charged as they are made.
    fn fits(&self, need: u64) -> Result<(), String> {
        if self.counting && need > self.left { Err(too_far(self.spent.saturating_add(need))) } else { Ok(()) }
    }
}

/// The register of which step `j` kept 1 or 2 bytes by themselves, with a mask or a store of so many, where it had more above them in its lowest 4, or 4 of a longer number; and how many bits.
pub(super) fn keeps_fewer(steps: &[crate::explain::Step], j: usize) -> Option<(u8, u32)> {
    let mask = crate::bits::taken(steps[j].word, steps[j].nzcv, &steps[j].x).filter(|run| run.first == 0).map(|run| (run.reg, run.len));
    let store = || match crate::a64::decode(steps[j].word) {
        crate::a64::Insn::Store { regs, .. } => match regs[..] { [(crate::a64::Reg::X(reg), bytes)] if reg != 31 => Some((reg, 8 * u32::from(bytes))), _ => None },
        _ => None,
    };
    let (reg, len) = mask.or_else(store).filter(|(_, len)| matches!(len, 8 | 16 | 32))?;
    let above = crate::bits::low(if len == 32 { 64 } else { 32 }) & !crate::bits::low(len);
    (above & steps[j].x[usize::from(reg)] != 0).then_some((reg, len))
}

/// The register whose lower 4 bytes the step moved to a register by themselves, where it had more above them, as `keeps_fewer` has it: a caller's `mov w0, w0`, which makes a `u32` longer.
fn keeps_lower_half(step: &crate::explain::Step) -> Option<(u8, u32)> {
    match crate::a64::decode(step.word) {
        crate::a64::Insn::Mov { rd: crate::a64::Reg::X(_), rm: crate::a64::Reg::X(reg), bytes: 4 } if reg != 31 && step.x[usize::from(reg)] >> 32 != 0 => Some((reg, 32)),
        _ => None,
    }
}

/// Whether the line that says why the chase stopped is printed under a leg that ends at `lw`: where the last write has no source line to go by, and
/// always where it was the budget, a place that did not hold the value or a number that was written in parts, which the reader has to be told of. That a store
/// does not cover the value is said where it is `lw` that does not: it can be of one before it too, which is not named.
fn says_why(why: &str, lw: &J) -> bool {
    [MAY_NOT_BE, IN_PARTS, TOO_MANY].contains(&why) || why.starts_with(TOO_FAR) || get_of(lw, "file").is_none_or(|f| *f == J::Null)
        || why == NOT_COVERED && get_of(lw, "whole") == Some(&J::Bool(false))
}

/// The windows and the budget over a recording: `longspin`, whose second landmark is 600,000 instructions.
#[cfg(test)]
mod window_tests {
    use super::*;

    fn longspin(tag: &str) -> PathBuf {
        let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::LONGSPIN).unwrap());
        let trace = std::env::temp_dir().join(format!("retrace-m67-{tag}-{}.bin", std::process::id()));
        retrace_core::record(&loaded, &trace).expect("record longspin");
        trace
    }

    /// An `explain`'s budget with `left` instructions, counting.
    fn give(e: &Exec, left: u64) {
        let mut b = e.budget.borrow_mut();
        *b = Budget::of(left);
        b.begin();
    }

    fn spent(e: &Exec) -> u64 { e.budget.borrow().spent }

    const AT: u64 = 500_000;

    /// A debugger that has made no window at a landmark has to step to one from the landmark's start, whatever another one of the same recording made,
    /// and is asked for that.
    #[test]
    fn a_second_debugger_on_a_landmark_is_asked_for_what_it_will_step() {
        let trace = longspin("second");
        let mut first = Exec::new(&trace).unwrap();
        give(&first, 10_000_000);
        first.chase_window(2, AT, 0).unwrap();
        first.release();
        let mut second = first.beside(&trace).unwrap();
        second.budget.borrow_mut().left = 100_000;
        let before = spent(&second);
        assert!(second.chase_window(2, AT, 0).is_err(), "stepped {}", spent(&second) - before);
        assert_eq!(spent(&second), before);
    }

    /// A window is made again, and grown, from checkpoints that are there: what the cache has evicted is not counted on. Its budget holds nothing.
    #[test]
    fn a_window_is_made_and_grown_again_though_the_cache_holds_nothing() {
        let trace = longspin("evicted");
        let mut e = Exec::open(&trace, Recordings::shared(), 0).unwrap();
        give(&e, 10_000_000);
        e.chase_window(2, AT, 0).unwrap();
        // Something else is looked at, as a search between two windows looks.
        e.reseek(1, 10).unwrap();
        let before = spent(&e);
        e.budget.borrow_mut().left = 80_000;
        let (mut k0, mut steps) = e.chase_window(2, AT, 0).unwrap();
        assert!(spent(&e) - before <= 8_192, "stepped {}", spent(&e) - before);
        let before = spent(&e);
        e.grow_window(2, 0, &mut k0, &mut steps).unwrap();
        assert_eq!((k0, steps.len() as u64), (AT - 65_536, 65_537));
        // All that is new but its last instruction, which the shorter window starts before.
        assert_eq!(spent(&e) - before, 65_536 - 8_192 - 1);
    }

    /// The places that a chase checks in a window are looked at from the window's own checkpoint, and what that steps is counted.
    #[test]
    fn what_checking_the_places_of_a_window_steps_is_counted_from_its_start() {
        let trace = longspin("places");
        let mut e = Exec::open(&trace, Recordings::shared(), 0).unwrap();
        give(&e, 10_000_000);
        let (k0, _) = e.chase_window(2, AT, 0).unwrap();
        let before = spent(&e);
        // w3 is 5 all through the spin.
        let five = Spot::Reg(crate::explain::Loc { reg: crate::a64::Reg::X(3), off: 0 });
        e.held_at((2, k0, 0), [(100, five, 4), (300, five, 4)].into_iter(), &[5, 0, 0, 0]).unwrap();
        assert_eq!(spent(&e) - before, 300);
    }

    /// The steps of the landmark's second that have a window kept from them, and the bytes all the kept ones hold.
/// The steps of a window are the same whether they run inside the guest or one exit at a time.
    fn a_window(slow: bool) -> Vec<crate::explain::Step> {
        let mut e = Exec::new(&longspin(if slow { "windowslow" } else { "windowfast" })).unwrap();
        e.reseek(1, 0).unwrap();
        e.sess_mut().set_fast_steps_for_test(!slow);
        let end = 210;
        let mut steps = Vec::new();
        if slow {
            for j in 0..=end {
                let (mut step, word) = e.step_here(0).unwrap();
                step.word = word.unwrap();
                steps.push(step);
                if j < end { e.sess_mut().step_insns(1).unwrap(); }
            }
        } else {
            steps = e.stepped(1, 0, 0, end).unwrap();
        }
        steps
    }

    #[test]
    fn a_window_holds_every_step_whichever_way_they_ran() {
        let (slow, fast) = (a_window(true), a_window(false));
        assert_eq!(slow.len(), 211);
        assert_eq!(format!("{slow:?}"), format!("{fast:?}"));
    }

        fn pins_of(e: &Exec) -> (Vec<u64>, usize) {
        let mut at: Vec<u64> = e.pins.iter().map(|p| p.1).collect();
        at.sort_unstable();
        (at, e.pins.iter().map(|p| p.2.approx_bytes()).sum())
    }

    /// The instructions that what `make` does is asked for before it is made: what the refusal under a budget with nothing left says.
    fn asked(e: &mut Exec, make: impl FnOnce(&mut Exec) -> Result<(), String>) -> u64 {
        give(e, 0);
        let why = make(e).expect_err("made with nothing left");
        assert_eq!(spent(e), 0, "a refusal stepped");
        why.strip_prefix("too far into the run (").and_then(|w| w.strip_suffix(" instructions)")).unwrap_or_else(|| panic!("{why}")).parse().unwrap()
    }

    /// A window of `LONG` steps back from here starts, and would start once grown, at these three steps.
    const LATE: u64 = 590_000;
    const STARTS: [u64; 3] = [LATE - 524_288, LATE - 65_536, LATE - 8_192];

    /// Make a window, make it again, and grow it, in a debugger whose kept checkpoints have room for `room` of them. Its cache holds nothing, so that
    /// what is stepped is all of what is asked for. Only the checkpoints nearest to the window are kept, and no others are stepped to.
    fn a_window_with_room_for(room: usize, tag: &str) {
        let trace = longspin(tag);
        let mut e = Exec::open(&trace, Recordings::shared(), 0).unwrap();
        e.reseek(2, 0).unwrap();
        let each = e.sess().checkpoint().approx_bytes();
        e.pin_budget = room * each + each / 2;
        let kept = STARTS[3 - room..].to_vec();

        let first = asked(&mut e, |e| e.chase_window(2, LATE, 0).map(drop));
        assert_eq!(first, LATE);
        give(&e, 10_000_000);
        let before = spent(&e);
        e.chase_window(2, LATE, 0).unwrap();
        assert_eq!(spent(&e) - before, first);
        let (at, bytes) = pins_of(&e);
        assert_eq!(at, kept);
        assert!(bytes <= e.pin_budget, "{bytes} bytes held, of {}", e.pin_budget);

        let again = asked(&mut e, |e| e.chase_window(2, LATE, 0).map(drop));
        assert_eq!(again, if room == 0 { LATE } else { 8_192 });
        give(&e, 10_000_000);
        let before = spent(&e);
        let (mut k0, mut steps) = e.chase_window(2, LATE, 0).unwrap();
        assert_eq!(spent(&e) - before, again);
        assert_eq!(pins_of(&e).0, kept);

        let grown = asked(&mut e, |e| e.grow_window(2, 0, &mut k0, &mut steps));
        // From a checkpoint where the longer window starts, when that one is kept. From the landmark's start when not.
        assert_eq!(grown, if room >= 2 { 65_536 - 8_192 } else { STARTS[2] });
        give(&e, 10_000_000);
        let before = spent(&e);
        e.grow_window(2, 0, &mut k0, &mut steps).unwrap();
        // All of it but its last instruction, which the shorter window starts before.
        assert_eq!(spent(&e) - before, grown - 1);
    }

    #[test]
    fn a_window_with_room_for_no_checkpoint_keeps_none() { a_window_with_room_for(0, "room0"); }

    #[test]
    fn a_window_with_room_for_one_checkpoint_keeps_where_it_starts() { a_window_with_room_for(1, "room1"); }

    #[test]
    fn a_window_with_room_for_two_checkpoints_keeps_the_nearest_two() { a_window_with_room_for(2, "room2"); }

    #[test]
    fn a_window_with_room_for_three_checkpoints_keeps_all() { a_window_with_room_for(3, "room3"); }

    /// The windows' checkpoints are in the cache too, so that a search made after a window, which seeks to near its end, starts near its end and
    /// steps no more than it did before there were kept checkpoints.
    #[test]
    fn the_end_of_a_grown_window_is_sought_again_from_near_it() {
        let trace = longspin("sought");
        let mut e = Exec::new(&trace).unwrap();
        give(&e, 10_000_000);
        let (mut k0, mut steps) = e.chase_window(2, LATE, 0).unwrap();
        e.grow_window(2, 0, &mut k0, &mut steps).unwrap();
        let before = spent(&e);
        assert_eq!(before, LATE + (65_536 - 8_192 - 1));
        e.reseek(2, LATE).unwrap();
        assert_eq!(spent(&e) - before, 8_192);
    }

    /// Every debugger a command opens draws on the one budget.
    #[test]
    fn a_debugger_opened_beside_draws_on_the_same_budget() {
        let trace = longspin("beside");
        let mut first = Exec::new(&trace).unwrap();
        give(&first, 10_000);
        first.release();
        let mut second = first.beside(&trace).unwrap();
        second.reseek(2, 1_000).unwrap();
        assert_eq!((spent(&first), first.budget.borrow().left), (1_000, 9_000));
    }

    /// The last write to a value is looked for in fewer bytes when the store found first does not cover it. A search refused on the way is the reason
    /// given, and not that the store does not cover the value: after a store, and after a system call.
    #[test]
    fn a_refused_search_for_fewer_bytes_says_it_is_the_budget() {
        let trace = longspin("wrote");
        let mut e = Exec::new(&trace).unwrap();
        let end = e.probe_window_len(1).unwrap();
        let cell = {
            e.reseek(1, end).unwrap();
            e.sess().thread_ctx(0).unwrap().regs.x[0] - 8
        };
        for (n, k, addr) in [(1, end, cell), (2, 1_000, cell + 8)] {
            e.cmd_goto(n, k, &mut std::io::sink()).unwrap();
            let bytes = e.sess().read_mem(addr, 8).unwrap();
            let mut f = compute::Followed::seen(vec![bytes[0], bytes[1], bytes[2], bytes[3], 0, 0, 0, 0]);
            give(&e, 1);
            let why = match e.wrote(n, k, addr, 8, &mut f) { Err(why) => why, Ok(found) => panic!("{found:?}") };
            assert!(why.starts_with(TOO_FAR), "at ({n}, {k}): {why}");
            *e.budget.borrow_mut() = Budget::unlimited();
        }
    }

    /// A store of more than the value is asked whether it only put the value back. Where the budget refuses the search for it, the window at it or a longer
    /// one, that is the reason given.
    #[test]
    fn a_refusal_on_the_way_to_what_a_store_did_says_it_is_the_budget() {
        let trace = longspin("word");
        let mut e = Exec::new(&trace).unwrap();
        let ends = [1, 2].map(|n| e.probe_window_len(n).unwrap());
        e.reseek(1, ends[0]).unwrap();
        let cell = e.sess().thread_ctx(0).unwrap().regs.x[0] - 8;
        let mut found = Vec::new();
        for (at, addr, left, refused) in [((1, ends[0]), cell, 0, "the search"), ((1, ends[0]), cell, 1, "the window"), ((2, ends[1]), cell + 24, 10_000_000, "a longer window")] {
            e.reseek(at.0, at.1).unwrap();
            let held = e.sess().read_mem(addr, 1).unwrap();
            give(&e, left);
            found.push((refused, e.writer(at, addr, held.as_slice().into())));
            *e.budget.borrow_mut() = Budget::unlimited();
        }
        assert!(found.iter().all(|(_, f)| f.as_ref().is_err_and(|why| why.starts_with(TOO_FAR))), "{found:?}");
        let lw = e.writer((1, ends[0]), cell, (&[5]).into()).unwrap();
        assert_eq!((get_of(&lw, "kind"), get_of(&lw, "value_after")), (Some(&J::Str("store".into())), Some(&J::Str("05".into()))));
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn begun(total: u64) -> Budget { let mut b = Budget::of(total); b.begin(); b }

    /// Nothing is counted while a panic's own question is made, the first one's or a later one's.
    #[test]
    fn what_is_stepped_for_a_panics_own_question_is_free() {
        let mut b = Budget::of(100);
        b.charge(1_000_000);
        b.may_search().unwrap();
        b.fits(1_000_000).unwrap();
        b.begin();
        b.charge(40);
        assert_eq!((b.left, b.spent), (60, 40));
        // The next panic's question is made though nothing may be left, and takes nothing.
        b.charge(1_000);
        b.pause();
        b.charge(1_000_000);
        b.may_search().unwrap();
        b.begin();
        assert_eq!((b.left, b.spent), (0, 1_040));
        assert!(b.may_search().is_err());
    }

    /// What a search steps is not known before it, so it is refused only when nothing is left, and takes what it stepped, down to nothing.
    #[test]
    fn a_search_is_refused_only_when_nothing_is_left() {
        let mut b = begun(1_000);
        b.charge(999);
        b.may_search().unwrap();
        b.charge(5_000);
        assert_eq!(b.left, 0);
        assert_eq!(b.may_search(), Err("too far into the run (5999 instructions)".into()));
    }

    #[test]
    fn one_budget_is_shared_by_two_chases() {
        let mut b = begun(EXPLAIN_BUDGET);
        b.fits(200_000_000).unwrap();
        b.charge(200_000_000);
        assert_eq!(b.fits(200_000_000), Err("too far into the run (400000000 instructions)".into()));
        b.fits(100_000_000).unwrap();
    }

    /// A window starts where it would if it had grown, and the longest is `WINDOW_MAX`.
    #[test]
    fn a_window_grows_by_eight_to_its_longest() {
        assert_eq!((grown(1_000_000, 991_808), grown(1_000_000, 934_464)), (Some(934_464), Some(475_712)));
        assert_eq!(grown(1_000_000, 475_712), None);
        assert_eq!((grown(20_000, 11_808), grown(20_000, 0)), (Some(0), None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explain::get_str;

    fn pos(n: u64, k: u64) -> J { J::Arr(vec![J::UInt(n), J::UInt(k)]) }

    fn sent(file: Option<&str>, function: &str) -> J {
        J::Obj(vec![
            ("syscall", J::Obj(vec![("number", J::UInt(133)), ("name", J::Str("sendto".into()))])),
            ("thread", J::UInt(0)), ("position", pos(435, 0)),
            ("function", J::Str(function.into())), ("file", file.map_or(J::Null, |f| J::Str(f.into()))), ("line", file.map_or(J::Null, |_| J::UInt(45))),
            ("source_address", J::Str("0x61d75".into())), ("recording", J::Str("/d/t.bin.child-7.retrace".into())),
        ])
    }

    #[test]
    fn a_move_of_4_bytes_leaves_the_upper_half_out() {
        // mov w0, w1 of 12885125583 and of its lower half; mov x0, x1; and w0, w1, #0xff
        let of = |x1: u64, word: u32| { let mut x = [0; 32]; x[1] = x1; keeps_lower_half(&crate::explain::Step { pc: 0x4000, word, x, nzcv: 0 }) };
        assert_eq!([of(12_885_125_583, 0x2a01_03e0), of(223_695, 0x2a01_03e0), of(12_885_125_583, 0xaa01_03e0), of(12_885_125_583, 0x1200_1c20)], [Some((1, 32)), None, None, None]);
    }

    /// A read of another program's bytes, as `last-write` answers one.
    fn outside_read(with_send: bool) -> J {
        let mut v = vec![
            ("kind", J::Str("syscall".into())), ("found", J::Bool(true)), ("position", pos(439, 0)),
            ("received", J::Obj(vec![("outside", J::Bool(true)), ("conn", J::Obj(vec![("local", J::Str("127.0.0.1:2".into())), ("peer", J::Str("127.0.0.1:1".into()))])),
                                     ("offset", J::UInt(5)), ("recording", J::Str("/d/t.bin.child-7.retrace".into()))])),
        ];
        if with_send { v.push(("sent", sent(Some("/w/crosschase.rs"), "crosschase::serve"))); v.push(("sender_last_write", J::Obj(vec![("kind", J::Str("store".into()))]))); }
        J::Obj(v)
    }

    /// The chase goes on only at a read of another program's bytes whose send was found: a read with no send (a peer not recorded, or two that
    /// could be) is where it ends, and so is an ordinary system call or a store.
    #[test]
    fn a_crossing_is_a_read_of_another_programs_bytes_whose_send_was_found() {
        let x = crossing_of(&outside_read(true)).expect("a read with its send");
        assert_eq!((x.recording, x.source, x.send_at, x.offset), (PathBuf::from("/d/t.bin.child-7.retrace"), 0x61d75, (435, 0), J::UInt(5)));
        assert!(crossing_of(&outside_read(false)).is_none(), "no send, no crossing");
        let store = J::Obj(vec![("kind", J::Str("store".into())), ("sent", sent(None, "f"))]);
        assert!(crossing_of(&store).is_none());
        let file_read = J::Obj(vec![("kind", J::Str("syscall".into())), ("received", J::Obj(vec![("outside", J::Bool(false))])), ("sent", sent(None, "f"))]);
        assert!(crossing_of(&file_read).is_none(), "not another program's bytes");
    }

    /// A send is shown with a program line only when it is the program's own: not a library's, not the runtime's.
    #[test]
    fn a_send_has_a_program_line_only_if_the_program_made_it() {
        assert_eq!(program_line(&sent(Some("/w/crosschase.rs"), "crosschase::serve")).as_deref(), Some("/w/crosschase.rs:45"));
        assert_eq!(program_line(&sent(None, "__sendto")), None, "no line");
        assert_eq!(program_line(&sent(Some("/rustc/abc/library/std/src/net.rs"), "crosschase::serve")), None, "the standard library's line");
        assert_eq!(program_line(&sent(Some("/w/x.rs"), "std::net::tcp::write")), None, "the runtime's function");
        assert_eq!(program_line(&sent(Some("/Users/u/.cargo/registry/src/hyper/io.rs"), "hyper::io::write")), None, "a dependency's");
    }

    /// `store` and `line_shared` stay in the JSON of a store whose line was printed and of no other, which its position and its recording say: the last
    /// write itself, and the sender's under a read of another program's bytes.
    #[test]
    fn the_json_says_of_a_neighbour_only_where_the_text_did() {
        let store = |n: u64, recording: Option<&str>| {
            let mut v = vec![("kind", J::Str("store".into())), ("found", J::Bool(true)), ("position", J::Arr(vec![J::UInt(n), J::UInt(1)])),
                ("store", J::Obj(vec![("size", J::UInt(8))])), ("line_shared", J::Bool(true))];
            if let Some(r) = recording { v.push(("recording", J::Str(r.into()))); }
            J::Obj(v)
        };
        let read = |sender: J| J::Obj(vec![("kind", J::Str("syscall".into())), ("sender_last_write", sender)]);
        let says = |j: &J| (get_of(j, "store").is_some(), get_of(j, "line_shared").is_some());
        let sender = |j: &J| says(get_of(j, "sender_last_write").unwrap());
        let mut said = Vec::new();
        said_by(&store(5, Some("/w/server")), &mut said);
        assert_eq!(says(&unsaid(store(5, Some("/w/server")), &said)), (true, true));
        // The same position in another recording, and another position in the same one.
        assert_eq!(says(&unsaid(store(5, None), &said)), (false, false));
        assert_eq!(says(&unsaid(store(6, Some("/w/server")), &said)), (false, false));
        assert_eq!(sender(&unsaid(read(store(5, Some("/w/server"))), &said)), (true, true));
        assert_eq!(sender(&unsaid(read(store(6, Some("/w/server"))), &said)), (false, false));
        // A `received` last write prints the sender's store under it.
        let mut said = Vec::new();
        said_by(&J::Obj(vec![("kind", J::Str("received".into())), ("sender_last_write", store(7, None))]), &mut said);
        assert_eq!(says(&unsaid(store(7, None), &said)), (true, true));
    }

    /// An object holding a position names its recording once; a leg's copies, connections and last write are all tagged, and the first leg's are not.
    #[test]
    fn a_leg_names_its_recording_on_every_object_with_a_position() {
        let rec = Path::new("/d/t.bin.child-7.retrace");
        let copy = J::Obj(vec![("line", J::UInt(47)), ("position", pos(433, 742))]);
        let mut o = Origin { address: 1, load: J::Null, last_write: J::Obj(vec![("found", J::Bool(false))]), stopped: None,
                             via: vec![J::Obj(vec![("address", hex(1)), ("last_write", J::Obj(vec![("position", pos(431, 0))]))])], copies: vec![(0, copy)], point: None, seen: vec![], less: None };
        o_tag(&mut o, rec);
        let named = |j: &J| get_str(j, "recording") == Some("/d/t.bin.child-7.retrace");
        assert!(named(&o.last_write) && named(&o.copies[0].1) && named(get_of(&o.via[0], "last_write").unwrap()));
        let again = tagged(&o.last_write, Path::new("/elsewhere"));
        assert_eq!(again, o.last_write, "a tag that is there stays");
        assert_eq!(tagged(&J::Null, rec), J::Null);
    }

    /// The earliest position a leg reached is its last write when one was found, a copy, or a connection inside it, whichever is first; a last
    /// write that was not found holds the cursor's position, which is no place the leg reached.
    #[test]
    fn the_earliest_position_of_a_leg_is_the_first_it_reached() {
        let copy = |n, k| (0, J::Obj(vec![("position", pos(n, k))]));
        let found = J::Obj(vec![("found", J::Bool(true)), ("position", pos(430, 10))]);
        let o = Origin { address: 0, load: J::Null, last_write: found, stopped: None, via: vec![], copies: vec![copy(436, 3), copy(431, 90)], point: None, seen: vec![], less: None };
        assert_eq!(earliest(&o), Some((430, 10)));
        let lost = J::Obj(vec![("found", J::Bool(false)), ("position", pos(1, 0))]);
        let o = Origin { last_write: lost, ..o };
        assert_eq!(earliest(&o), Some((431, 90)), "the copies are what it reached");
        let bare = Origin { address: 0, load: J::Null, last_write: J::Obj(vec![("found", J::Bool(false))]), stopped: None, via: vec![], copies: vec![], point: None, seen: vec![], less: None };
        assert_eq!(earliest(&bare), None);
        let read = |read| Origin { point: Some(Point { n: 429, k: 7, thread: 0, addr: 0x9000, size: 1, read }), ..Origin::at(0, J::Obj(vec![("found", J::Bool(false))])) };
        assert_eq!(earliest(&read(true)), Some((429, 7)), "the load of what nothing wrote");
        assert_eq!(earliest(&read(false)), None, "a store is there as the last write");
    }

    /// A recording the chase meets again is met earlier; the same place, or a later one, is retrace's bug and says so.
    #[test]
    fn a_recording_met_again_must_be_met_earlier() {
        let t = Path::new("/d/t.bin");
        assert!(met_earlier(t, (435, 1365), (439, 0)).is_ok());
        assert!(met_earlier(t, (439, 0), (439, 5)).is_ok(), "the same landmark, earlier in it");
        for (start, before) in [((439, 0), (439, 0)), ((440, 0), (439, 0)), ((439, 9), (439, 5))] {
            let e = met_earlier(t, start, before).expect_err("not earlier");
            assert!(e.contains("/d/t.bin") && e.contains("a bug in retrace"), "{e}");
        }
    }

    /// `ask:` after a leg opens that leg's recording at its answer: the last write when it was found, else the last copy, else where it started, a send.
    #[test]
    fn the_ask_after_a_crossing_names_the_last_recording_at_its_answer() {
        let ask = |last_write: J, copies: Vec<J>| {
            let mut went = Went::default();
            let leg = Origin { copies: copies.into_iter().map(|c| (0, c)).collect(), ..Origin::at(0, last_write) };
            went.on(Rc::from(Path::new("/d/t.bin.child-7.retrace")), leg, (435, 0));
            went.ask()
        };
        let at = |p: J| J::Obj(vec![("position", p)]);
        let found = J::Obj(vec![("found", J::Bool(true)), ("position", pos(434, 1482))]);
        assert_eq!(ask(found, vec![at(pos(433, 9))]).as_deref(), Some("retrace debug /d/t.bin.child-7.retrace --script 'goto 434 1482; bt'"));
        let lost = J::Obj(vec![("found", J::Bool(false)), ("position", pos(1, 0))]);
        assert_eq!(ask(lost.clone(), vec![at(pos(434, 1483)), at(pos(432, 7))]).as_deref(), Some("retrace debug /d/t.bin.child-7.retrace --script 'goto 432 7; bt'"), "the last copy");
        assert_eq!(ask(lost, vec![]).as_deref(), Some("retrace debug /d/t.bin.child-7.retrace --script 'goto 435 0; bt'"), "the send");
        assert_eq!(Went::default().ask(), None, "nothing was crossed");
    }

    /// A step shows the read it was made at: the call, thread and position, and the recording only when it is not the one the user opened.
    #[test]
    fn a_step_shows_the_read_it_was_made_at() {
        let lw = J::Obj(vec![("kind", J::Str("syscall".into())), ("thread", J::UInt(2)), ("position", pos(442, 0)),
                             ("syscall", J::Obj(vec![("number", J::UInt(29)), ("name", J::Str("recvfrom".into()))]))]);
        let here = read_of(&lw, None).unwrap();
        assert_eq!(get_of(&here, "position"), Some(&pos(442, 0)));
        assert_eq!(get_of(&here, "thread"), Some(&J::UInt(2)));
        assert_eq!(get_str(get_of(&here, "syscall").unwrap(), "name"), Some("recvfrom"));
        assert!(get_of(&here, "recording").is_none(), "the opened recording is not named");
        let there = read_of(&lw, Some(Path::new("/d/t.bin.child-7.retrace"))).unwrap();
        assert_eq!(get_str(&there, "recording"), Some("/d/t.bin.child-7.retrace"));
    }

    /// A position the chase needs and does not have is not made up: it is a bug in retrace, said as one.
    #[test]
    fn a_position_that_is_missing_is_a_bug_and_not_a_guess() {
        let no_position = J::Obj(vec![("kind", J::Str("syscall".into())), ("thread", J::UInt(0)), ("syscall", J::Obj(vec![]))]);
        for e in [read_of(&no_position, None).unwrap_err(), need_position(&no_position, "a store").unwrap_err()] {
            assert!(e.contains("has no position") && e.contains("a bug in retrace"), "{e}");
        }
        let origin = Origin { address: 0, load: J::Null, last_write: J::Obj(vec![("found", J::Bool(true)), ("kind", J::Str("store".into()))]), stopped: None, via: vec![], copies: vec![], point: None, seen: vec![], less: None };
        let e = print_later_leg(&mut Vec::new(), &origin, "", &Cell::new(false)).unwrap_err();
        assert!(e.contains("a bug in retrace"), "a found last write with no position prints no `(0, 0)`: {e}");
        let copy = J::Obj(vec![("line", J::UInt(7))]);
        let origin = Origin { last_write: J::Obj(vec![("found", J::Bool(false))]), copies: vec![(0, copy)], ..origin };
        let e = print_later_leg(&mut Vec::new(), &origin, "", &Cell::new(false)).unwrap_err();
        assert!(e.contains("a copy in a leg has no position"), "{e}");
    }

    /// Both bytes of a number in a mapped file that another program changed, one after the other: neither is said to be what the program's own call wrote.
    #[test]
    fn what_another_program_changed_is_printed_as_that() {
        let seen = |byte: u64, more: Vec<(&'static str, J)>| J::Obj([vec![("found", J::Bool(true)), ("kind", J::Str("another_program".into())), ("thread", J::UInt(0)), ("position", pos(440 + byte, 0)),
            ("syscall", J::Obj(vec![("number", J::UInt(7)), ("name", J::Str("wait4".into()))])), ("part", J::Obj(vec![("bytes", J::Arr(vec![J::UInt(byte)])), ("of", J::UInt(2))]))], more].concat());
        let mut out = Vec::new();
        print_writer(&mut out, &seen(1, vec![("rest", seen(0, vec![]))]), "u16", (441, 0), &Cell::new(false)).unwrap();
        let said = String::from_utf8(out).unwrap();
        assert_eq!(said.lines().collect::<Vec<_>>(), ["retrace:   last write: another program changed the file, seen after wait4 on thread 0, (441, 0), to the high byte of the 2 bytes of the number",
                                                      "retrace:     the low byte was last written by another program, seen after wait4 on thread 0, (440, 0)"]);
    }

    /// A store in `f` at line 30 of `/w/a.rs`, and the lines that `print_writer` says of it when `by` computed what it stored.
    fn store_with(by: &Computed) -> (J, Vec<String>) {
        let lw = with_computed(J::Obj(vec![("kind", J::Str("store".into())), ("thread", J::UInt(0)), ("function", J::Str("f".into())), ("file", J::Str("/w/a.rs".into())), ("line", J::UInt(30))]), Some(by));
        let mut out = Vec::new();
        print_writer(&mut out, &lw, "u8", (1, 2), &Cell::new(false)).unwrap();
        let said = String::from_utf8(out).unwrap().lines().skip(1).map(|l| l.trim_start_matches("retrace:").trim().to_string()).collect();
        (get_of(&lw, "computed").cloned().unwrap_or(J::Bool(false)), said)
    }

    /// The line of what made a constant is never said, nor in the JSON. Its function is, when that is not the store's.
    #[test]
    fn what_computed_a_stored_value_has_a_line_only_when_it_is_one_to_go_by() {
        let by = |function: &str, line: u64, lined: bool| Computed { at: J::Obj(vec![("function", J::Str(function.into())), ("file", J::Str("/w/a.rs".into())), ("line", J::UInt(line))]), lined, near: false };
        let json = |function: Option<&str>, at: Option<u64>| {
            let mut v: Vec<(&'static str, J)> = function.map(|f| ("function", J::Str(f.into()))).into_iter().collect();
            v.extend([("file", at.map_or(J::Null, |_| J::Str("/w/a.rs".into()))), ("line", at.map_or(J::Null, J::UInt))]);
            J::Obj(v)
        };
        assert_eq!(store_with(&by("f", 29, true)), (json(None, Some(29)), vec!["computed at /w/a.rs:29".to_string()]));
        assert_eq!(store_with(&by("f", 29, false)), (json(None, None), vec![]), "the store's function: nothing is left to say");
        assert_eq!(store_with(&by("g", 16, true)), (json(Some("g"), Some(16)), vec!["computed in g at /w/a.rs:16".to_string()]));
        assert_eq!(store_with(&by("g", 16, false)), (json(Some("g"), None), vec!["computed in g".to_string()]));
        assert_eq!(store_with(&by("f", 30, true)), (J::Bool(false), vec![]), "the store's own line says it");
        // In optimised code the line can be another statement's, which is said, and what that means once.
        let near = |function: &str, line: u64, lined: bool| store_with(&Computed { near: true, ..by(function, line, lined) });
        let note = "near: this code is optimised, so the line can be a neighbouring statement's, or the call of a function that was inlined".to_string();
        assert_eq!(near("g", 16, true), (with_near(json(Some("g"), Some(16))), vec!["computed in g near /w/a.rs:16".to_string(), note.clone()]));
        assert_eq!(near("f", 29, true), (with_near(json(None, Some(29))), vec!["computed near /w/a.rs:29".to_string(), note]));
        assert_eq!(near("g", 16, false), (json(Some("g"), None), vec!["computed in g".to_string()]));
        let (mut out, said) = (Vec::new(), Cell::new(false));
        for near in [false, true, true] { say_near(&mut out, near, &said).unwrap(); }
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1);
    }
}

#[cfg(test)]
mod type_words_tests {
    use super::*;

    #[test]
    fn a_type_lldb_did_not_tell_in_time_is_not_said_to_be_missing() {
        assert_eq!(no_type_words(&crate::tool::no_answer("lldb", 30)), "its type could not be read, since lldb did not answer within 30 s");
        assert_eq!(no_type_words("the debug info does not list the assert's left operand"), "its type is not in the debug info");
    }
}
