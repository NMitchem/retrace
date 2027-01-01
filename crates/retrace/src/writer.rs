//! Which store wrote the bits that `explain` follows. A search of the recording finds the last instruction that wrote their bytes, and that can be a
//! neighbour's: a store writes no less than a byte, and an optimised build often more, so whoever sets one member of a struct can read the members around it and
//! put them back. The bits lay there when that store's own load read them, so it is passed by, and the write before the load is the next to look at.

use super::*;
use super::held::Kept;
use crate::a64::{decode, Insn, Reg};
use crate::explain::{Spot, Step};
use crate::slice::{self, End, Live};

/// Why a store of more than the bits that are followed is not named: nothing says whether it changed them or only put them back.
const MAY_SHARE: &str = "it may share a byte with another value";

/// Why the last write is not named where it wrote only a part of what is followed.
pub(super) const NOT_COVERED: &str = "the store does not cover the value";

/// Why the chase of a number ends at its last write where that wrote only some of its bytes, and another store the others.
pub(super) const IN_PARTS: &str = "it was written in parts";

/// How many pieces a copy of one number is taken to come in.
const PIECES: usize = 8;

/// Where a number lay whole before a copy brought it on in pieces: its place, and the last of the loads that read it there. `copies` are the program's own
/// lines that wrote the pieces, the last first.
pub(super) struct Whole { pub addr: u64, pub at: (usize, u64), pub thread: u32, pub pc: u64, pub seen: Vec<Seen>, pub copies: Vec<J> }

/// From where the bytes that the last of the steps stored at an address were copied: their place, the loads that read them there, and where they were on the way.
type Copied = (u64, Vec<usize>, Vec<(usize, Spot, u64)>);
type WayBack = fn(&[Step], u64, u64) -> Option<Copied>;

/// By registers, as a whole value is followed.
fn walked_back(steps: &[Step], addr: u64, len: u64) -> Option<Copied> {
    let mut spots = Vec::new();
    match crate::explain::walk_from(steps, steps.len() - 1, addr, (len, false), &mut spots) {
        Ok((crate::explain::Walk::Mem { addr, at }, read)) if read == len => Some((addr, vec![at], spots)),
        _ => None,
    }
}

/// By their bits, each byte by itself: they may have been moved, and nothing else.
fn traced_back(steps: &[Step], addr: u64, len: u64) -> Option<Copied> {
    let (end, mut from, mut loads) = (steps.len() - 1, None, Vec::new());
    for i in 0..len {
        let Live { reg, lo, .. } = slice::stored(&steps[end], addr + i, 1)?;
        let t = slice::trace_some(steps, end, reg, 0xff << (8 * lo));
        let moved = t.end == End::Done && !t.chosen && t.trail.iter().all(|i| t.kept.contains(i)) && [&t.fixed, &t.bases, &t.others, &t.zeros].iter().all(|made| made.is_empty());
        let &[slice::Input { addr: there, size: 1, at, cut: None, .. }] = t.inputs.as_slice() else { return None };
        if !moved || *from.get_or_insert(there.wrapping_sub(i)) != there.wrapping_sub(i) { return None; }
        if !loads.contains(&at) { loads.push(at); }
    }
    Some((from?, loads, Vec::new()))
}

/// What a store did with the bits that are followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Did {
    /// It wrote all of them, and they were made on the way to it or came from another place.
    Write,
    /// It wrote some of them, in these of the bytes.
    WriteSome(Bytes),
    /// It put back what the load at this instruction had read there.
    PutBack(u64),
    /// It wrote what lies beside them.
    Nothing,
}

/// Some of the first 8 bytes at a place, a bit for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bytes(u8);

impl Bytes {
    fn of(bytes: impl Iterator<Item = u64>) -> Bytes { Bytes(bytes.fold(0, |all, i| all | 1 << i)) }

    fn each(self) -> impl Iterator<Item = u64> { (0..8).filter(move |i| self.0 >> i & 1 == 1) }

    fn count(self) -> u64 { u64::from(self.0.count_ones()) }

    /// The first and the last of them, where there are none between that are not of them.
    fn run(self) -> Option<(u64, u64)> {
        let (first, last) = (self.each().next()?, self.each().last()?);
        (last + 1 - first == self.count()).then_some((first, last))
    }

    /// Those of the first `size` that are not of them, as runs of an offset and a length.
    fn others(self, size: u64) -> Vec<(u64, u64)> {
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for i in (0..size).filter(|i| self.0 >> i & 1 == 0) {
            match runs.last_mut() { Some((at, len)) if *at + *len == i => *len += 1, _ => runs.push((i, 1)) }
        }
        runs
    }

    /// Which they are of the `size` bytes of a number.
    fn named(self, size: u64) -> Option<String> {
        Some(match (self.run()?, self.count()) {
            ((0, _), 1) => "the low byte".into(),
            ((0, _), n) => format!("the low {n}"),
            ((_, last), 1) if last + 1 == size => "the high byte".into(),
            ((_, last), n) if last + 1 == size => format!("the high {n}"),
            ((first, _), 1) => format!("byte {first}"),
            ((first, last), _) => format!("bytes {first} to {last}"),
        })
    }

    /// The same of a number of `size` bytes that lies in memory in the other order.
    fn turned(self, size: u64) -> Bytes { Bytes::of(self.each().map(|i| size - 1 - i)) }

    fn json(self, size: u64) -> J { J::Obj(vec![("bytes", J::Arr(self.each().map(J::UInt).collect())), ("of", J::UInt(size))]) }

    fn read(lw: &J) -> Option<(Bytes, u64)> {
        let part = get_of(lw, "part")?;
        let Some(J::Arr(bytes)) = get_of(part, "bytes") else { return None };
        Some((Bytes::of(bytes.iter().filter_map(|b| match b { J::UInt(i) if *i < 8 => Some(*i), _ => None })), crate::explain::get_u64(part, "of")?))
    }
}

/// Whether the bytes that the last write `lw` is to are those of a number with the highest first.
pub(super) fn in_network_order(lw: &J) -> bool { get_of(lw, "network_order") == Some(&J::Bool(true)) }

/// After the last write `lw`, where it is one of only some of the bytes of a number: which.
pub(super) fn part_of(lw: &J) -> String {
    let of = |(part, size): (Bytes, u64)| Some(format!(", to {} of the {size} bytes of the number", if in_network_order(lw) { part.turned(size) } else { part }.named(size)?));
    Bytes::read(lw).and_then(of).unwrap_or_default()
}

/// What is said of the last write to the bytes of a number that its last write `lw` left, which is in it as `rest`: that write, and the words before it.
pub(super) fn rest_of(lw: &J) -> Option<(String, &J)> {
    let rest = get_of(lw, "rest")?;
    let ((last, size), (part, _)) = (Bytes::read(lw)?, Bytes::read(rest)?);
    let part = if in_network_order(lw) { part.turned(size) } else { part };
    let left = size - last.count();
    let were = |n: u64| if n == 1 { "was" } else { "were" };
    let which = if part.count() < left { format!("{} of the other {left} bytes {}", part.count(), were(part.count())) } else {
        match part.named(size) {
            Some(one) if left == 1 => format!("{one} was"),
            Some(run) if part.run().is_some_and(|(first, last)| first == 0 || last + 1 == size) => format!("{run} bytes were"),
            Some(run) => format!("{run} were"),
            None => format!("the other {left} bytes were"),
        }
    };
    Some((format!("{which} last written by"), rest))
}

/// The last write to a `piece` of memory, and its position, where there is one.
struct Found { at: Option<(u64, u64)>, lw: J, piece: (u64, u64) }

/// The pieces that a watchpoint can hold, of 1, 2, 4 or 8 bytes at a multiple of their size, which have the `size` bytes at `addr` in them: one, or two where
/// those lie across a multiple of 8.
fn watchable(addr: u64, size: u64) -> Vec<(u64, u64)> {
    match [1, 2, 4, 8].into_iter().find(|p| addr + size <= (addr & !(p - 1)) + p) {
        Some(p) => vec![(addr & !(p - 1), p)],
        None => { let middle = (addr | 7) + 1; [watchable(addr, middle - addr), watchable(middle, addr + size - middle)].concat() }
    }
}

/// `lw`, the last write to the `size` bytes at `at`, with what the `len` bytes at `addr` among them held before it and after. Null where they are not among
/// them.
fn narrowed_to(lw: J, (at, size): (u64, u64), addr: u64, len: u64) -> J {
    let J::Obj(v) = lw else { return lw };
    let inside = addr.checked_sub(at).filter(|lo| lo + len <= size).map(|lo| (2 * lo as usize, 2 * (lo + len) as usize));
    J::Obj(v.into_iter().map(|(key, value)| match (key, &value) {
        ("value_before" | "value_after", J::Str(s)) => (key, inside.and_then(|(lo, hi)| s.get(lo..hi)).map_or(J::Null, |s| J::Str(s.into()))),
        _ => (key, value),
    }).collect())
}

/// `lw`, a system call that wrote to a piece of memory with others in it than the bytes that are followed, for those: `by_it` are they, with what a search for each
/// says. Where what it wrote there was sent from is where the first of them was, and not where the piece begins. None where it did not write them all.
fn sent_from_there(lw: J, by_it: &[(u64, J)]) -> J {
    const OF_A_SEND: [&str; 3] = ["received", "sent", "sender_last_write"];
    let J::Obj(v) = lw else { return lw };
    let mut v: Vec<(&'static str, J)> = v.into_iter().filter(|(key, _)| !OF_A_SEND.contains(key)).collect();
    if !v.contains(&("kind", J::Str("another_program".into()))) { v = overlay(v, vec![("kind", J::Str("syscall".into()))]); }
    let (Some((0, first)), Some((last, end))) = (by_it.first(), by_it.last()) else { return J::Obj(v) };
    v = overlay(v, ["kind"].iter().chain(&OF_A_SEND).filter_map(|&key| Some((key, get_of(first, key)?.clone()))).collect());
    // As one it came where the first and the last byte were in one send, as far apart as here.
    let from = |lw: &J| get_of(lw, "sent").map(|sent| (position_of(sent), get_of(sent, "recording").cloned(), address_of(sent, "source_address")));
    let together = match (from(first), from(end)) { (Some((n, there, Some(a))), Some((m, too, Some(b)))) => (n, there) == (m, too) && b.checked_sub(a) == Some(*last), _ => false };
    if let (false, Some((_, J::Obj(sent)))) = (together, v.iter_mut().find(|(key, _)| *key == "sent")) { sent.push(("whole", J::Bool(false))); }
    J::Obj(v)
}

/// `lw`, the last write to the first `size` bytes of a number, whose size nothing said, where `later` wrote some of the `read` that it was read with: how many
/// of them it is of.
pub(super) fn of_the_low(lw: J, later: Option<(u64, u64)>, size: u64, read: u64) -> J {
    match lw {
        J::Obj(v) if size < read && later.is_some() && later != position_of(&J::Obj(v.clone())) => J::Obj(overlay(v, vec![("low_bytes", J::UInt(size)), ("read_bytes", J::UInt(read))])),
        lw => lw,
    }
}

/// `read`, a read of bytes that a program sent, for the number `held` of which only the first byte is followed on.
pub(super) fn first_of(read: J, held: &mut Kept, less: &mut Option<Less>) -> J {
    let of = vec![("first_byte_of", J::UInt(held.bytes.len() as u64))];
    (*held, *less) = (held.first(1), Some(Less::First));
    J::Obj(overlay(match read { J::Obj(v) => v, _ => Vec::new() }, of))
}

/// `lw`, a write to only some of the bits that are followed.
fn of_some(lw: J) -> J {
    match lw { J::Obj(v) => J::Obj(overlay(v, vec![("whole", J::Bool(false))])), lw => lw }
}

/// Whether one line of the program made both the last write `lw` to a number and the one before it to the others of its bytes.
fn by_one_line(lw: &J) -> bool {
    let line = |lw: &J| crate::explain::own_copy(lw).map(|by| ["function", "file", "line", "thread"].map(|key| get_of(&by, key).cloned()));
    get_of(lw, "rest").and_then(line).is_some_and(|rest| line(lw) == Some(rest))
}

/// Whether the write `lw` changed other bits of the bytes that the bits `held` lie in.
fn changed_beside(lw: &J, held: Kept) -> bool {
    let bytes = |key| crate::explain::get_str(lw, key).and_then(crate::explain::bytes_of_hex);
    let (Some(before), Some(after)) = (bytes("value_before"), bytes("value_after")) else { return false };
    before.iter().zip(&after).enumerate().any(|(i, (a, b))| (a ^ b) & !held.mask(i) != 0)
}

impl Exec {
    /// `last_to`, for a write that has to be of all of those bits.
    #[cfg(test)]
    pub(super) fn writer(&mut self, at: (usize, u64), addr: u64, held: Kept) -> Result<J, String> {
        match self.last_to(at, addr, held)? { (lw, None) => Ok(lw), _ => Err(NOT_COVERED.into()) }
    }

    /// The last write before `(n, k)` to the bits `held` of the bytes at `addr`, as `written_before` has it, and where it did not write all of those bits, in
    /// which of the bytes it did. Moves the cursor.
    pub(super) fn last_to(&mut self, (n, mut k): (usize, u64), addr: u64, held: Kept) -> Result<(J, Option<Bytes>), String> {
        let (mut n, size) = (n, held.bytes.len() as u64);
        if size > 8 { return Ok((self.written_before(n, k, addr, size)?, None)); }
        for _ in 0..=CHASE_HOPS {
            let mut last: Option<Found> = None;
            for piece in watchable(addr, size) {
                let lw = self.written_before(n, k, piece.0, piece.1)?;
                let at = position_of(&lw).filter(|_| get_of(&lw, "found") == Some(&J::Bool(true)));
                if last.as_ref().is_none_or(|before| at > before.at) { last = Some(Found { at, lw, piece }); }
            }
            let Found { at, lw, piece } = last.expect("a value has at least one byte");
            let whole = piece == (addr, size);
            let mut lw = if whole { lw } else { narrowed_to(lw, piece, addr, size) };
            let Some((wn, wk)) = at else { return Ok((lw, None)) };
            let store = crate::explain::get_str(&lw, "kind") == Some("store");
            // The search for the other piece left the cursor at the last write to that one.
            if !whole { self.cmd_goto(wn as usize, wk, &mut std::io::sink())?; }
            let did = match thread_of(&lw) {
                Some(thread) if store => self.what_it_did((wn as usize, wk), thread, addr, held)?,
                _ if whole => self.a_call_wrote((n, k), &lw, addr, held)?.map_or(Did::Write, Did::WriteSome),
                _ => {
                    let by_it = self.each_wrote((n, k), at, addr, held)?;
                    let all = by_it.len() == (0..size as usize).filter(|&i| held.mask(i) != 0).count();
                    lw = sent_from_there(lw, if all { &by_it[..] } else { &[] });
                    if by_it.is_empty() { Did::Nothing } else if all { Did::Write } else { Did::WriteSome(Bytes::of(by_it.iter().map(|b| b.0))) }
                }
            };
            match did {
                Did::Write if !store || held.all() && whole => return Ok((lw, None)),
                Did::Write => { self.cmd_goto(wn as usize, wk, &mut std::io::sink())?; return Ok((self.beside_too(lw, addr, held), None)); }
                Did::WriteSome(part) => return Ok((lw, Some(part))),
                // The value was there all the same.
                Did::PutBack(load) => { self.holds(&lw, held)?; (n, k) = (wn as usize, load); }
                Did::Nothing => { self.holds(&lw, held)?; (n, k) = (wn as usize, wk); }
            }
        }
        Err(format!("it was copied more than {CHASE_HOPS} times"))
    }

    /// Those of the bytes that `held` has a part in at `addr` that the write at `at` was the last to before `(n, k)`, each with what the search for it says. How
    /// much a system call wrote is not known here, so each is asked about.
    fn each_wrote(&mut self, (n, k): (usize, u64), at: Option<(u64, u64)>, addr: u64, held: Kept) -> Result<Vec<(u64, J)>, String> {
        let mut by_it = Vec::new();
        for i in (0..held.bytes.len() as u64).filter(|&i| held.mask(i as usize) != 0) {
            let lw = self.written_before(n, k, addr + i, 1)?;
            if position_of(&lw) == at { by_it.push((i, lw)); }
        }
        Ok(by_it)
    }

    /// Which of the bytes `held` at `addr` the system call wrote whose write `lw` is the last to them before `(n, k)`, where that is not all. What came through
    /// a stream is told by the first of them, and where it did not come as one that is said.
    fn a_call_wrote(&mut self, (n, k): (usize, u64), lw: &J, addr: u64, held: Kept) -> Result<Option<Bytes>, String> {
        let (at, size) = (position_of(lw), held.bytes.len() as u64);
        // Of another program's change to a mapped file only the bytes that differ are recorded, not how many it wrote: a number whose size is known is its.
        if crate::explain::get_str(lw, "kind") == Some("another_program") && held.all() && held.fewer().is_empty() { return Ok(None); }
        if size == 1 || get_of(lw, "received").is_some() || get_of(lw, "sent").is_some() { return Ok(None); }
        // It wrote what lies between two bytes that it wrote.
        let mut ends = true;
        for i in [0, size - 1] { ends &= position_of(&self.written_before(n, k, addr + i, 1)?) == at; }
        if ends { return Ok(None); }
        let part = Bytes::of(self.each_wrote((n, k), at, addr, held)?.iter().map(|b| b.0));
        Ok((part.count() < size).then_some(part))
    }

    /// `found`, what `last_to` says of the number `held` at `addr` before `at`, and why the chase ends at it. A store to what can lie above the number did not write
    /// it, where nothing says how many of the bytes are its own: the last write to fewer that hold it is looked for then, and `held` and `less` are those. One that
    /// wrote only some of a number's own bytes is named with the one that wrote the others.
    pub(super) fn all_of(&mut self, at: (usize, u64), addr: u64, mut found: (J, Option<Bytes>), held: &mut Kept, less: &mut Option<Less>) -> Result<(J, Option<String>), String> {
        let (read, mut later) = (held.bytes.len() as u64, None);
        for fewer in held.fewer() {
            if found.1.is_none() { break; }
            later = later.or(position_of(&found.0));
            (*held, *less) = (held.first(fewer as usize), Some(Less::Whole(fewer)));
            found = self.last_to(at, addr, *held)?;
        }
        match found {
            (lw, None) => Ok((of_the_low(lw, later, held.bytes.len() as u64, read.min(held.typed.map_or(u64::MAX, |bits| u64::from(bits / 8)))), None)),
            (lw, Some(part)) => self.in_parts(lw, part, addr, *held)?.map(|lw| (lw, Some(IN_PARTS.to_string()))).ok_or_else(|| NOT_COVERED.into()),
        }
    }

    /// `read`, a read of what a program sent whose recording this is, for the number `held` of it: with the last write to that before the send, as `all_of` has it, and
    /// why the chase ends at it. The one that `last-write` found asked about as many bytes as a watchpoint holds, which can be more than the number has, or fewer, so it
    /// can be of what lies beside the number, or of a part of it. Where only the first byte is followed on, that is in `read` and in `less`.
    pub(super) fn across_send(&mut self, mut read: J, held: &mut Kept, less: &mut Option<Less>) -> Result<(J, Option<String>), String> {
        let Some((sent, before)) = get_of(&read, "sent").cloned().zip(get_of(&read, "sender_last_write").cloned()) else { return Ok((read, None)) };
        let Some(((n, _), addr)) = position_of(&sent).zip(address_of(&sent, "source_address")) else { return Ok((read, None)) };
        if held.bytes.len() > 1 && !sent_together(&sent, held.bytes.len() as u64) {
            // What lies above the number can be a 0: it is followed as with anything else there.
            match held.fewer().into_iter().find(|&fewer| fewer > 1 && sent_together(&sent, fewer)) {
                Some(fewer) => (*held, *less) = (held.first(fewer as usize), Some(Less::Whole(fewer))),
                None => read = first_of(read, held, less),
            }
        }
        if held.bytes.len() > 8 || self.wrote_all(&before, addr, *held)? { return Ok((read, None)); }
        self.budget.borrow().may_search()?;
        self.park_before_event(n as usize)?;
        let at = (self.n, self.k);
        // As the search for `before` was: where that write is itself a read of what was sent, the chase crosses there next.
        let was = std::mem::replace(&mut self.nested, true);
        let mut found = self.last_to(at, addr, *held).and_then(|found| self.all_of(at, addr, found, held, less));
        // Three bytes, or five to seven, one line stores in parts too, and so does a copy of the library's. That line is named with the first of them, which is followed on.
        if !held.bytes.len().is_power_of_two() && found.as_ref().is_ok_and(|(lw, parts)| parts.is_some() && by_one_line(lw)) {
            read = first_of(read, held, less);
            found = self.last_to(at, addr, *held).map(|(lw, _)| (lw, None));
        }
        // The last write wrote some of it, whatever is known of the rest: it is named with that, and the chase ends there.
        if found.as_ref().is_err_and(|why| why == NOT_COVERED) {
            found = self.last_to(at, addr, *held).map(|(lw, some)| if some.is_some() { (of_some(lw), Some(NOT_COVERED.to_string())) } else { (lw, None) });
        }
        self.nested = was;
        found.map(|(lw, parts)| (J::Obj(overlay(match read { J::Obj(v) => v, _ => Vec::new() }, vec![("sender_last_write", lw)])), parts))
    }

    /// Whether `lw`, the last write to so many bytes at `addr` as its `value_after` has, is that to all of `held` there, and did not only put them back.
    fn wrote_all(&mut self, lw: &J, addr: u64, held: Kept) -> Result<bool, String> {
        use crate::explain::{bytes_of_hex, get_str};
        let bytes = |key| get_str(lw, key).and_then(bytes_of_hex).unwrap_or_default();
        let (size, before, after) = (held.bytes.len(), bytes("value_before"), bytes("value_after"));
        // Of the others, a later write can be the last.
        if after.len() < size { return Ok(false); }
        let (Some("store"), Some((n, k)), Some(thread)) = (get_str(lw, "kind"), position_of(lw), thread_of(lw)) else {
            // What came through a stream is told by the first of the bytes that were asked about.
            return Ok(after.len() == size && (get_of(lw, "received").is_some() || get_of(lw, "sent").is_some()));
        };
        self.cmd_goto(n as usize, k, &mut std::io::sink())?;
        let (step, word) = self.step_here(thread)?;
        let step = Step { word: word.unwrap_or(0), ..step };
        if !matches!(decode(step.word), Insn::Store { .. }) { return Ok(true); }
        if (0..size).any(|i| held.mask(i) != 0 && slice::stored(&step, addr + i as u64, 1).is_none()) { return Ok(false); }
        let same = before.iter().zip(&after).take(size).all(|(before, after)| before == after);
        Ok(!same || !matches!(self.what_it_did((n as usize, k), thread, addr, held), Ok(Did::PutBack(_))))
    }

    /// Where the number `held`, which several stores wrote to `addr` before `(n, k)`, lay whole before them: a copy can move its bytes in pieces, as `memcpy` does
    /// where a number doesn't lie on its boundary, and as a small enum with a number in it is handed on in registers. `None` where a piece was made rather than
    /// copied, where they came from places that don't lie as the pieces do, and where something wrote there between the first load of it and the last.
    pub(super) fn whole_before(&mut self, (n, k): (usize, u64), addr: u64, held: Kept) -> Result<Option<Whole>, String> {
        let (size, mut runs, mut pieces, mut copies) = (held.bytes.len() as u64, vec![(0, held.bytes.len() as u64)], Vec::new(), Vec::new());
        if !held.all() || size > 8 { return Ok(None); }
        for _ in 0..PIECES {
            let Some((from, len)) = runs.pop() else { break };
            let (lw, some) = self.last_to((n, k), addr + from, held.bytes[from as usize..(from + len) as usize].into())?;
            let (lo, hi) = match some { None => (0, len - 1), Some(some) => match some.run() { Some(run) => run, None => return Ok(None) } };
            runs.extend([(from, lo), (from + hi + 1, len - 1 - hi)].into_iter().filter(|&(_, len)| len > 0));
            let (Some("store"), Some((sn, sk)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(None) };
            pieces.push((from + lo, hi + 1 - lo, (sn as usize, sk), thread));
            if let Some(copy) = crate::explain::own_copy(&lw) { copies.push(((sn, sk), copy)); }
        }
        if !runs.is_empty() { return Ok(None); }
        copies.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        // One line that wrote several pieces is named once.
        let mut lines: Vec<(usize, J)> = Vec::new();
        for (_, copy) in copies { push_copy(&mut lines, 0, copy); }
        let copies: Vec<J> = lines.into_iter().map(|(_, copy)| copy).collect();
        // The nearest place first, which names more of the copies on the way. Bits that went through a register beside others are followed one byte at a time.
        for way in [walked_back, traced_back] {
            let Some((w, first)) = self.lay_at(&pieces, addr, held, way)? else { continue };
            // All of it was there at once if nothing was written to it since the first load.
            let (lw, _) = self.last_to(w.at, w.addr, held)?;
            if position_of(&lw).is_none_or(|(n, k)| (n as usize, k) < first) { return Ok(Some(Whole { copies, ..w })); }
        }
        Ok(None)
    }

    /// The one place that all of `pieces` came from by `way`, each an offset into the number, a length, and the store that wrote it, and the first load of them.
    #[allow(clippy::type_complexity)]
    fn lay_at(&mut self, pieces: &[(u64, u64, (usize, u64), u32)], addr: u64, held: Kept, way: WayBack) -> Result<Option<(Whole, (usize, u64))>, String> {
        let (mut whole, mut first) = (None::<Whole>, (usize::MAX, u64::MAX));
        for &(from, len, (n, k), thread) in pieces {
            let (k0, steps) = self.chase_window(n, k, thread)?;
            let Some((there, loads, mut spots)) = way(&steps, addr + from, len) else { return Ok(None) };
            spots.extend(loads.iter().map(|&i| (i, Spot::Mem(there), len)));
            self.held_at((n, k0, thread), spots.into_iter(), &held.bytes[from as usize..(from + len) as usize])?;
            let there = there.wrapping_sub(from);
            for i in loads {
                let at = (n, k0 + i as u64);
                first = first.min(at);
                let seen = Seen { n, k: at.1, addr: there, block: self.block_copied(n, &steps, i) };
                match &mut whole {
                    None => whole = Some(Whole { addr: there, at, thread, pc: steps[i].pc, seen: vec![seen], copies: Vec::new() }),
                    Some(w) if w.addr == there => { w.seen.push(seen); if at > w.at { (w.at, w.thread, w.pc) = (at, thread, steps[i].pc); } }
                    Some(_) => return Ok(None),
                }
            }
        }
        Ok(whole.map(|w| (w, first)))
    }

    /// Which of the bytes `held` at `addr` the write `lw` wrote, the last to them before `(n, k)`, where that is not all.
    pub(super) fn wrote_some(&mut self, at: (usize, u64), lw: &J, addr: u64, held: Kept) -> Result<Option<Bytes>, String> {
        let size = held.bytes.len() as u64;
        if size > 8 || get_of(lw, "found") != Some(&J::Bool(true)) { return Ok(None); }
        let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(lw, "kind"), position_of(lw), thread_of(lw)) else { return self.a_call_wrote(at, lw, addr, held) };
        self.cmd_goto(n as usize, k, &mut std::io::sink())?;
        let (step, word) = self.step_here(thread)?;
        let step = Step { word: word.unwrap_or(0), ..step };
        if !matches!(decode(step.word), Insn::Store { .. }) { return Ok(None); }
        let part = Bytes::of((0..size).filter(|i| slice::stored(&step, addr + i, 1).is_some()));
        Ok((part.count() < size && part.count() > 0).then_some(part))
    }

    /// `lw`, the last write to the number `held` at `addr`, which wrote only its bytes `part`, with those and with the last write before it to the others. `None`
    /// where nothing says how wide the number is and fewer of the bytes hold it too, where it is some bits of a word, and where nothing is known of the other write.
    pub(super) fn in_parts(&mut self, lw: J, part: Bytes, addr: u64, held: Kept) -> Result<Option<J>, String> {
        let size = held.bytes.len() as u64;
        // The fewest bytes that hold it are its own, however wide it is.
        let wide = held.fewer().is_empty();
        let (Some((n, k)), true, true, Some((first, last))) = (position_of(&lw), held.all(), wide, part.run()) else { return Ok(None) };
        let mut rest: Option<((u64, u64), J, Vec<u64>)> = None;
        for (from, len) in part.others(size) {
            let left: Kept = held.bytes[from as usize..(from + len) as usize].into();
            let (found, some) = match self.last_to((n as usize, k), addr + from, left) {
                Ok(found) => found,
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(_) => return Ok(None),
            };
            let Some(at) = position_of(&found).filter(|_| get_of(&found, "found") == Some(&J::Bool(true))) else { return Ok(None) };
            let wrote = (0..len).filter(|i| some.is_none_or(|some| some.0 >> i & 1 == 1)).map(|i| from + i);
            match &mut rest {
                Some((there, _, bytes)) if *there == at => bytes.extend(wrote),
                Some((there, ..)) if *there > at => {}
                _ => {
                    self.cmd_goto(at.0 as usize, at.1, &mut std::io::sink())?;
                    let (lo, hi) = Bytes::of(wrote.clone().map(|i| i - from)).run().unwrap_or((0, len - 1));
                    rest = Some((at, self.beside_too(found, addr + from + lo, left.first((hi + 1 - lo) as usize)), wrote.collect()));
                }
            }
        }
        let Some((_, J::Obj(rest), bytes)) = rest else { return Ok(None) };
        self.cmd_goto(n as usize, k, &mut std::io::sink())?;
        let lw = self.beside_too(lw, addr + first, held.first((last + 1 - first) as usize));
        let rest = J::Obj(overlay(rest, vec![("part", Bytes::of(bytes.into_iter()).json(size))]));
        Ok(match lw { J::Obj(v) => Some(J::Obj(overlay(v, vec![("part", part.json(size)), ("rest", rest)]))), _ => None })
    }

    /// What `last-write` says of the line of a store that wrote more than was asked about, for a search that asked about more than the bits `held` of the bytes at
    /// `addr`. A member of a bitfield has others in its own bytes: where those changed too, the store wrote more than this one.
    fn beside_too(&mut self, lw: J, addr: u64, held: Kept) -> J {
        let written = self.step_here(self.sess().current_thread()).ok().and_then(|(step, word)| slice::written(&Step { word: word?, ..step }));
        let pc = address_of(&lw, "pc").unwrap_or(0);
        let size = if changed_beside(&lw, held) { 0 } else { held.bytes.len() as u64 };
        match (super::super::neighbours_line(crate::explain::is_own_line(&lw), written, addr, size, || self.optimised(pc)), lw) {
            (Some((at, size)), J::Obj(v)) => J::Obj(overlay(v, vec![("store", J::Obj(vec![("address", hex(at)), ("size", J::UInt(size))])), ("line_shared", J::Bool(true))])),
            (_, lw) => lw,
        }
    }

    /// What the store at `(n, k)` on `thread` did with the bits `held` of the bytes at `addr`. An error where that cannot be told.
    fn what_it_did(&mut self, (n, k): (usize, u64), thread: u32, addr: u64, held: Kept) -> Result<Did, String> {
        let (step, word) = self.step_here(thread)?;
        let step = Step { word: word.unwrap_or(0), ..step };
        // One that `decode` does not know is taken to have written it all: the chase from it stops there and says so.
        if !matches!(decode(step.word), Insn::Store { .. }) { return Ok(Did::Write); }
        let size = held.bytes.len() as u64;
        let wrote = |i: &u64| slice::stored(&step, addr + i, 1).is_some();
        let followed: Vec<u64> = (0..size).filter(|&i| held.mask(i as usize) != 0).collect();
        let (Some(&lo), Some(&hi)) = (followed.iter().find(|i| wrote(i)), followed.iter().rfind(|i| wrote(i))) else { return Ok(Did::Nothing) };
        let some = if followed.iter().all(wrote) { Did::Write } else { Did::WriteSome(Bytes::of(followed.iter().copied().filter(wrote))) };
        // A store of nothing else is of the value.
        if some == Did::Write && held.all() && slice::written(&step).is_some_and(|(_, bytes)| bytes == size) { return Ok(some); }
        // Two registers that each wrote a part of it.
        let Some(Live { reg, lo: from, .. }) = slice::stored(&step, addr + lo, hi + 1 - lo) else { return Ok(some) };
        if reg == Reg::X(31) { return Ok(some); }
        let bits = (lo..=hi).fold(0u128, |bits, i| bits | u128::from(held.mask(i as usize)) << (8 * (i - lo))) << (8 * from);
        let place = slice::Input { addr: addr + lo, size: hi + 1 - lo, at: 0, float: false, cut: held.bits_of(lo, hi) };
        let (mut k0, mut steps) = self.chase_window(n, k, thread)?;
        loop {
            match slice::put_back(&steps, (k - k0) as usize, reg, bits, &place) {
                Ok(load) => {
                    self.held_at((n, k0, thread), [(load, Spot::Mem(addr), size)].into_iter(), held)?;
                    return Ok(Did::PutBack(k0 + load as u64));
                }
                Err(End::Done) => return Ok(some),
                Err(End::Window(_)) if k0 == 0 => return Err("the value came from before the last system call".into()),
                Err(End::Window(_)) => self.grow_window(n, thread, &mut k0, &mut steps)?,
                // Its register had all of the value, whatever that is from: the chase from the store ends where this did, and says why.
                Err(_) if held.all() => return Ok(some),
                Err(_) => return Err(MAY_SHARE.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_watched_by_the_least_that_a_watchpoint_can_hold() {
        assert_eq!([watchable(0x1000, 4), watchable(0x1003, 1), watchable(0x1002, 2)], [vec![(0x1000, 4)], vec![(0x1003, 1)], vec![(0x1002, 2)]]);
        assert_eq!([watchable(0x1001, 3), watchable(0x1001, 2), watchable(0x1002, 4)], [vec![(0x1000, 4)], vec![(0x1000, 4)], vec![(0x1000, 8)]]);
        assert_eq!([watchable(0x1006, 4), watchable(0x1007, 8)], [vec![(0x1006, 2), (0x1008, 2)], vec![(0x1007, 1), (0x1008, 8)]]);
    }

    #[test]
    fn the_part_of_a_number_that_a_store_wrote_is_named_and_so_is_the_rest() {
        let store = |bytes: &[u64], of: u64| vec![("part", Bytes::of(bytes.iter().copied()).json(of))];
        let said = |last: &[u64], rest: &[u64], of: u64| {
            let lw = J::Obj([store(last, of), vec![("rest", J::Obj(store(rest, of)))]].concat());
            (part_of(&lw), rest_of(&lw).unwrap().0)
        };
        let words = |a: &str, b: &str| (format!(", to {a} bytes of the number"), format!("{b} last written by"));
        assert_eq!(said(&[4, 5, 6, 7], &[0, 1, 2, 3], 8), words("the high 4 of the 8", "the low 4 bytes were"));
        assert_eq!(said(&[0, 1, 2, 3], &[4, 5, 6, 7], 8), words("the low 4 of the 8", "the high 4 bytes were"));
        assert_eq!(said(&[1], &[0], 2), words("the high byte of the 2", "the low byte was"));
        assert_eq!(said(&[0], &[1, 2, 3], 4), words("the low byte of the 4", "the high 3 bytes were"));
        assert_eq!(said(&[2, 3], &[0, 1, 4, 5, 6, 7], 8), words("bytes 2 to 3 of the 8", "the other 6 bytes were"));
        assert_eq!(said(&[2], &[0, 1, 3], 4), words("byte 2 of the 4", "the other 3 bytes were"));
        // One that does not have all the others either.
        assert_eq!(said(&[4, 5, 6, 7], &[2, 3], 8), words("the high 4 of the 8", "2 of the other 4 bytes were"));
        assert_eq!(said(&[1, 2, 3], &[0], 4), words("the high 3 of the 4", "the low byte was"));
        assert_eq!(said(&[4, 5, 6, 7], &[3], 8), words("the high 4 of the 8", "1 of the other 4 bytes was"));
        // The same bytes of a number that lies in memory with the highest first.
        let lw = J::Obj([store(&[1], 2), vec![("rest", J::Obj(store(&[0], 2))), ("network_order", J::Bool(true))]].concat());
        assert_eq!((part_of(&lw), rest_of(&lw).unwrap().0), words("the low byte of the 2", "the high byte was"));
        assert_eq!((part_of(&J::Obj(vec![])), rest_of(&J::Obj(vec![]))), (String::new(), None));
        assert_eq!([0b1111_0000u8, 0b0000_1100, 0].map(|b| Bytes(b).others(8)), [vec![(0, 4)], vec![(0, 2), (4, 4)], vec![(0, 8)]]);
    }

    /// A number at the third byte of a piece that a read wrote: what it was sent from is two bytes after what the piece was, and it came as one where its last byte
    /// did from as much further on in the same send.
    #[test]
    fn a_read_of_more_than_a_number_says_where_the_number_was_sent_from() {
        let sent = |n: u64, from: u64| J::Obj(vec![("position", J::Arr(vec![J::UInt(n), J::UInt(0)])), ("source_address", J::Str(format!("{from:#x}")))]);
        let read = |kind: &str, sent: Option<J>| {
            let of = sent.map(|sent| vec![("sent", sent), ("sender_last_write", J::Str("its own".into()))]).unwrap_or_default();
            J::Obj([vec![("kind", J::Str(kind.into())), ("value_after", J::Str("0a0b".into()))], of].concat())
        };
        let piece = || read("received", Some(sent(7, 0x2000)));
        let from = |by_it: &[(u64, J)]| {
            let lw = sent_from_there(piece(), by_it);
            let of = get_of(&lw, "sent").map(|sent| (address_of(sent, "source_address").unwrap(), get_of(sent, "whole").cloned()));
            assert_eq!((get_of(&lw, "value_after"), get_of(&lw, "sender_last_write").is_some()), (Some(&J::Str("0a0b".into())), of.is_some()));
            (crate::explain::get_str(&lw, "kind").unwrap().to_string(), of)
        };
        let (received, call, apart) = (String::from("received"), String::from("syscall"), Some(J::Bool(false)));
        let byte = |n, from| read("received", Some(sent(n, from)));
        assert_eq!(from(&[(0, byte(7, 0x2002)), (1, byte(7, 0x2003)), (2, byte(7, 0x2004))]), (received.clone(), Some((0x2002, None))));
        assert_eq!(from(&[(0, byte(7, 0x2002)), (1, byte(9, 0x2003))]), (received.clone(), Some((0x2002, apart.clone()))), "two sends");
        assert_eq!(from(&[(0, byte(7, 0x2002)), (1, byte(7, 0x3000))]), (received, Some((0x2002, apart))), "two buffers of one send");
        // The number did not come through a stream though what lies before it did, and the read did not write all of it.
        assert_eq!(from(&[(0, read("syscall", None)), (1, read("syscall", None))]), (call.clone(), None));
        assert_eq!(from(&[]), (call, None));
    }

    /// What another program changed in a mapped file was seen after a call, which did not write it: that stays so where more was looked at than the number.
    #[test]
    fn what_another_program_changed_is_not_said_to_be_the_calls() {
        let seen = || J::Obj(vec![("kind", J::Str("another_program".into())), ("value_after", J::Str("0a0b".into()))]);
        for by_it in [vec![], vec![(0, seen()), (1, seen())]] {
            assert_eq!(crate::explain::get_str(&sent_from_there(seen(), &by_it), "kind"), Some("another_program"));
        }
    }

    /// Two stores of one line, or of a copy of the library's that it called, and those of two lines. The library's own code is no line of the program's.
    #[test]
    fn one_line_of_the_program_can_make_both_stores_of_a_number() {
        let at = |function: &str, file: &str, line: u64| vec![("function", J::Str(function.into())), ("file", J::Str(file.into())), ("line", J::UInt(line))];
        let store = |at: Vec<(&'static str, J)>, thread: u64, under: Vec<J>| J::Obj([at, vec![("found", J::Bool(true)), ("kind", J::Str("store".into())), ("thread", J::UInt(thread)), ("frames", J::Arr(under))]].concat());
        let own = |line, thread| store(at("app::put", "/w/app.rs", line), thread, vec![]);
        let copy = |line| store(at("alloc::vec::push", "/lib/rustlib/vec.rs", 9), 0, vec![J::Obj(at("alloc::vec::push", "/lib/rustlib/vec.rs", 9)), J::Obj(at("app::put", "/w/app.rs", line))]);
        let both = |last: J, rest: J| match last { J::Obj(v) => by_one_line(&J::Obj(overlay(v, vec![("rest", rest)]))), _ => unreachable!() };
        assert_eq!([both(own(7, 0), own(7, 0)), both(copy(7), copy(7)), both(copy(7), own(7, 0))], [true; 3]);
        assert_eq!([both(own(7, 0), own(8, 0)), both(own(7, 0), own(7, 1)), both(copy(7), copy(8))], [false; 3]);
        let library = || store(at("alloc::vec::push", "/lib/rustlib/vec.rs", 9), 0, vec![]);
        assert!(!both(library(), library()) && !by_one_line(&own(7, 0)));
    }

    #[test]
    fn a_wider_search_says_what_the_value_was_before_and_after() {
        let lw = |before: &str, after: &str| J::Obj(vec![("kind", J::Str("store".into())), ("value_before", J::Str(before.into())), ("value_after", J::Str(after.into()))]);
        assert_eq!(narrowed_to(lw("00010203", "10111213"), (0x1000, 4), 0x1001, 2), lw("0102", "1112"));
        // Bits 3 to 10 of two bytes, and the three below them.
        let held = |lw: &J| changed_beside(lw, Kept { cut: Some(slice::Bits { first: 3, width: 8 }), ..(&[0xf8, 0x07]).into() });
        assert_eq!([lw("0000", "f807"), lw("0000", "f907"), lw("0100", "f107"), lw("0010", "f807")].map(|lw| held(&lw)), [false, true, false, true]);
        let across = narrowed_to(lw("0001", "1011"), (0x1006, 2), 0x1006, 4);
        assert_eq!([get_of(&across, "value_before"), get_of(&across, "value_after")], [Some(&J::Null); 2]);
    }
}
