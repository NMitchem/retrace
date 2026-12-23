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

/// What a store did with the bits that are followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Did {
    /// It wrote all of them, and they were made on the way to it or came from another place.
    Write,
    /// It wrote some of them.
    WriteSome,
    /// It put back what the load at this instruction had read there.
    PutBack(u64),
    /// It wrote what lies beside them.
    Nothing,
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
        match self.last_to(at, addr, held)? { (lw, true) => Ok(lw), _ => Err(NOT_COVERED.into()) }
    }

    /// The last write before `(n, k)` to the bits `held` of the bytes at `addr`, as `written_before` has it, and whether it wrote all of those bits. Leaves the
    /// cursor at it.
    pub(super) fn last_to(&mut self, (n, mut k): (usize, u64), addr: u64, held: Kept) -> Result<(J, bool), String> {
        let (mut n, size) = (n, held.bytes.len() as u64);
        if size > 8 { return Ok((self.written_before(n, k, addr, size)?, true)); }
        for _ in 0..=CHASE_HOPS {
            let mut last: Option<Found> = None;
            for piece in watchable(addr, size) {
                let lw = self.written_before(n, k, piece.0, piece.1)?;
                let at = position_of(&lw).filter(|_| get_of(&lw, "found") == Some(&J::Bool(true)));
                if last.as_ref().is_none_or(|before| at > before.at) { last = Some(Found { at, lw, piece }); }
            }
            let Found { at, lw, piece } = last.expect("a value has at least one byte");
            let whole = piece == (addr, size);
            let lw = if whole { lw } else { narrowed_to(lw, piece, addr, size) };
            let Some((wn, wk)) = at else { return Ok((lw, true)) };
            let store = crate::explain::get_str(&lw, "kind") == Some("store");
            let did = match thread_of(&lw) {
                Some(thread) if store => self.what_it_did((wn as usize, wk), thread, addr, held)?,
                // How much of a piece a call wrote is not known here: it is asked of each byte that is followed.
                _ if whole => Did::Write,
                _ => {
                    let mut by_it = Vec::new();
                    for i in (0..size).filter(|&i| held.mask(i as usize) != 0) { by_it.push(position_of(&self.written_before(n, k, addr + i, 1)?) == at); }
                    if by_it.iter().all(|&b| b) { Did::Write } else if by_it.contains(&true) { Did::WriteSome } else { Did::Nothing }
                }
            };
            match did {
                Did::Write if !store || whole && held.all() => return Ok((lw, true)),
                Did::Write => { self.cmd_goto(wn as usize, wk, &mut std::io::sink())?; return Ok((self.beside_too(lw, addr, held), true)); }
                Did::WriteSome => return Ok((lw, false)),
                // The value was there all the same.
                Did::PutBack(load) => { self.holds(&lw, held)?; (n, k) = (wn as usize, load); }
                Did::Nothing => { self.holds(&lw, held)?; (n, k) = (wn as usize, wk); }
            }
        }
        Err(format!("the word it is in was written more than {CHASE_HOPS} times with it unchanged"))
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
        let some = if followed.iter().all(wrote) { Did::Write } else { Did::WriteSome };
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
                Err(_) => return Err(if held.all() { MAY_NOT_BE } else { MAY_SHARE }.into()),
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
