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

    /// Whether they are the lowest of the bytes `held` and all others of those are 0: a number that fits them is written by a write of these.
    pub(super) fn have_all(self, held: Kept) -> bool {
        self.run().is_some_and(|(first, last)| first == 0 && held.bytes[(last as usize + 1).min(held.bytes.len())..].iter().all(|b| *b == 0))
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

/// Whether the bytes of all pieces that were `found` came by one run of one send: by one call, from places that lie side by side as the pieces do. What came with a
/// single piece did, unless the send says otherwise.
fn is_one_run(found: &[Found]) -> bool {
    let run = |f: &Found| get_of(&f.lw, "sent").and_then(|sent| Some((position_of(sent)?, address_of(sent, "source_address")?.wrapping_sub(f.piece.0))));
    let whole = |f: &Found| get_of(&f.lw, "sent").and_then(|sent| get_of(sent, "whole")) != Some(&J::Bool(false));
    found.len() == 1 || found.iter().all(|f| whole(f) && run(f).is_some() && run(f) == run(&found[0]))
}

/// `lw`, a read of bytes that did not come by one send: the send that it names has only the first of them.
fn of_more_sends(lw: J) -> J {
    let sent = get_of(&lw, "sent").cloned();
    match (lw, sent) { (J::Obj(v), Some(J::Obj(sent))) => J::Obj(overlay(v, vec![("sent", J::Obj(overlay(sent, vec![("whole", J::Bool(false))])))])), (lw, _) => lw }
}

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

/// `lw`, the last write to the first `size` bytes of a number, whose size nothing said, where `later` wrote some of the `read` that it was read with: how many
/// of them it is of.
pub(super) fn of_the_low(lw: J, later: Option<(u64, u64)>, size: u64, read: u64) -> J {
    match lw {
        J::Obj(v) if size < read && later.is_some() && later != position_of(&J::Obj(v.clone())) => J::Obj(overlay(v, vec![("low_bytes", J::UInt(size)), ("read_bytes", J::UInt(read))])),
        lw => lw,
    }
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
    /// which of the bytes it did. Leaves the cursor at it.
    pub(super) fn last_to(&mut self, (n, mut k): (usize, u64), addr: u64, held: Kept) -> Result<(J, Option<Bytes>), String> {
        let (mut n, size) = (n, held.bytes.len() as u64);
        if size > 8 { return Ok((self.written_before(n, k, addr, size)?, None)); }
        for _ in 0..=CHASE_HOPS {
            let mut found = Vec::new();
            for piece in watchable(addr, size) {
                let lw = self.written_before(n, k, piece.0, piece.1)?;
                let at = position_of(&lw).filter(|_| get_of(&lw, "found") == Some(&J::Bool(true)));
                found.push(Found { at, lw, piece });
            }
            let one = is_one_run(&found);
            // The last of them, and of two that one call wrote the lower.
            let Found { at, lw, piece } = found.into_iter().reduce(|before, f| if f.at > before.at { f } else { before }).expect("a value has at least one byte");
            let whole = piece == (addr, size);
            let lw = if whole { lw } else { narrowed_to(lw, piece, addr, size) };
            let Some((wn, wk)) = at else { return Ok((lw, None)) };
            let store = crate::explain::get_str(&lw, "kind") == Some("store");
            let did = match thread_of(&lw) {
                Some(thread) if store => self.what_it_did((wn as usize, wk), thread, addr, held)?,
                _ if whole => self.a_call_wrote((n, k), &lw, addr, held)?.map_or(Did::Write, Did::WriteSome),
                _ => {
                    let by_it = self.each_wrote((n, k), at, addr, held)?;
                    if by_it.iter().all(|b| b.1) { Did::Write } else if by_it.iter().any(|b| b.1) { Did::WriteSome(Bytes::of(by_it.iter().filter(|b| b.1).map(|b| b.0))) } else { Did::Nothing }
                }
            };
            match did {
                // The first byte is followed then, and is looked for by itself at the sender.
                Did::Write if !store && !one && get_of(&lw, "sent").is_some() => return Ok((of_more_sends(self.written_before(n, k, addr, 1)?), None)),
                Did::Write if !store && !whole => return Ok((self.sent_with_more(lw, piece.0, addr, held)?, None)),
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

    /// `lw`, the read that wrote the bytes `held` at `addr` and others beside them, from `at` on, with the last write to these alone where this program had sent them: one to the
    /// others there can have been later. The send says then that it has them all, whose number no watchpoint holds.
    fn sent_with_more(&mut self, lw: J, at: u64, addr: u64, held: Kept) -> Result<J, String> {
        let kind = |lw: &J| crate::explain::get_str(lw, "kind").map(str::to_string);
        let of = get_of(&lw, "sent").zip(get_of(&lw, "sender_last_write")).filter(|(sent, by)| get_of(sent, "recording").is_none() && get_of(sent, "whole").is_none() && kind(by).as_deref() == Some("store"));
        let Some((sent, (sn, sk), from)) = of.and_then(|(sent, _)| Some((sent.clone(), position_of(sent)?, address_of(sent, "source_address")? + (addr - at)))) else { return Ok(lw) };
        let phase = self.phase;
        let by = self.last_to((sn as usize, sk), from, held);
        if let Some((n, k)) = position_of(&lw) { self.recover((n as usize, k, phase))?; }
        if let Err(why) = &by { if why.starts_with(super::TOO_FAR) { return Err(why.clone()); } }
        let (Ok((by, None)), J::Obj(v), J::Obj(sent)) = (by, &lw, sent) else { return Ok(lw) };
        if kind(&by).as_deref() != Some("store") { return Ok(lw); }
        Ok(J::Obj(overlay(v.clone(), vec![("sent", J::Obj(overlay(sent, vec![("source_address", hex(from)), ("whole", J::Bool(true))]))), ("sender_last_write", by)])))
    }

    /// Which of the bytes that `held` has a part in at `addr` the write at `at` was the last to before `(n, k)`. How much a system call wrote is not known here,
    /// so each is asked about.
    fn each_wrote(&mut self, (n, k): (usize, u64), at: Option<(u64, u64)>, addr: u64, held: Kept) -> Result<Vec<(u64, bool)>, String> {
        (0..held.bytes.len() as u64).filter(|&i| held.mask(i as usize) != 0).map(|i| Ok((i, position_of(&self.written_before(n, k, addr + i, 1)?) == at))).collect()
    }

    /// Which of the bytes `held` at `addr` the system call wrote whose write `lw` is the last to them before `(n, k)`, where that is not all. What came through
    /// a stream is told by the first of them, and where it did not come as one that is said.
    fn a_call_wrote(&mut self, (n, k): (usize, u64), lw: &J, addr: u64, held: Kept) -> Result<Option<Bytes>, String> {
        let (at, size) = (position_of(lw), held.bytes.len() as u64);
        if size == 1 || get_of(lw, "received").is_some() || get_of(lw, "sent").is_some() { return Ok(None); }
        // It wrote what lies between two bytes that it wrote.
        let mut ends = true;
        for i in [0, size - 1] { ends &= position_of(&self.written_before(n, k, addr + i, 1)?) == at; }
        if ends { return Ok(None); }
        let part = Bytes::of(self.each_wrote((n, k), at, addr, held)?.into_iter().filter(|b| b.1).map(|b| b.0));
        Ok((part.count() < size).then_some(part))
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
