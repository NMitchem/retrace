//! What `explain`'s chase of a copy checks of itself. A value that was only copied is equal wherever it was, so the bytes that are followed must be in every
//! place the chase says they came from. Where they are not, a rule of ours read an instruction wrongly: nothing is said of that place, and the chase ends.
//!
//! It is a net and not a rule. A place that holds the same bytes by chance passes.

use super::*;
use crate::explain::{Spot, bytes_of_hex, get, get_str};
use crate::a64::Reg;
use crate::bits::low;
use crate::made::Num;
use crate::slice::{self, Bits};

/// Why a chase ended where a place did not hold what was followed, or something may have written it that nothing says did.
pub(super) const MAY_NOT_BE: &str = "it may have come from an instruction retrace does not follow";

/// What is followed as it lies in memory: these bytes, and of a value that is not all of them its bits.
#[derive(Clone, Copy, Debug)]
pub(super) struct Kept<'a> {
    pub bytes: &'a [u8],
    pub cut: Option<Bits>,
    /// Of a number whose size nothing said (`Followed::of_text`), whether it is below zero: the bytes are those that a load read, and the ones above the fewest
    /// that hold it can be another value.
    pub of_text: Option<bool>,
    /// Whether it is a number that is known to have no sign.
    pub plain: bool,
    /// Whether the text shows it below 0: its highest bit is its sign.
    pub below: bool,
    /// How many bits its type has, where that is known: no more of what it was read with are its own.
    pub typed: Option<u32>,
}

impl<'a> From<&'a [u8]> for Kept<'a> { fn from(bytes: &'a [u8]) -> Self { Kept { bytes, cut: None, of_text: None, plain: false, below: false, typed: None } } }
impl<'a, const N: usize> From<&'a [u8; N]> for Kept<'a> { fn from(bytes: &'a [u8; N]) -> Self { Kept { bytes, cut: None, of_text: None, plain: false, below: false, typed: None } } }

impl<'a> Kept<'a> {
    /// Whether all of the bytes are.
    pub fn all(self) -> bool { self.cut.is_none() }

    /// The bits of byte `i` that are followed.
    pub fn mask(self, i: usize) -> u8 { self.cut.map_or(0xff, |c| (c.mask() >> (8 * i)) as u8) }

    /// Of its bytes `lo..=hi`, the bits that are followed, where those are not all.
    pub fn bits_of(self, lo: u64, hi: u64) -> Option<Bits> {
        let of = Bits::of(self.cut?.mask() >> (8 * lo) & low(8 * (hi + 1 - lo) as u32));
        (u64::from(of.width) != 8 * (hi + 1 - lo)).then_some(of)
    }

    /// How many of its bytes are the number's, where the last of `steps` stored them at `addr`. One store can write the number of a text and what lies above
    /// it: as much of that is the number's as was made or read with it, and where that isn't known the fewest bytes that hold it are followed.
    pub fn own(self, steps: &[crate::explain::Step], addr: u64) -> u64 {
        let (size, at) = (self.bytes.len() as u64, steps.len() - 1);
        if self.of_text.is_none() { return size; }
        let fewest = || [1, 2, 4].into_iter().find(|&fewer| fewer < size && self.holds(fewer)).unwrap_or(size);
        match slice::stored(&steps[at], addr, size) {
            Some(slice::Live { reg: Reg::X(reg), lo, .. }) => slice::width_at(steps, at, reg, (lo, size), &|size| self.holds(size)).unwrap_or(size),
            _ => fewest(),
        }
    }

    /// What is left of it to follow, where that is its first `size` bytes.
    pub fn less(self, size: u64) -> Option<Less> { (size < self.bytes.len() as u64).then_some(Less::Whole(size)) }

    /// Whether the first `size` bytes are what is followed as well.
    pub fn holds(self, size: u64) -> bool {
        let number = |size: usize| self.of_text.and_then(|neg| Num::read(self.bytes.get(..size)?, Some(neg)));
        size as usize == self.bytes.len() || number(size as usize).is_some_and(|n| Some(n) == number(self.bytes.len()))
    }

    /// The counts below its own that hold the number too, largest first: those that a type has, and the fewest of all. That one can be three, or five to seven, where
    /// the code took the number out of a word, and what is above it is another's then, a 0 too.
    pub fn fewer(self) -> Vec<u64> {
        let holding: Vec<u64> = (1..self.bytes.len() as u64).rev().filter(|&n| self.holds(n)).collect();
        holding.iter().copied().filter(|n| n.is_power_of_two() || Some(n) == holding.last()).collect()
    }

    /// Only its first `n` bytes.
    pub fn first(self, n: usize) -> Kept<'a> { Kept { bytes: &self.bytes[..n.min(self.bytes.len())], ..self } }

    /// Whether `there` holds the same.
    fn is(self, there: &[u8]) -> bool {
        there.len() == self.bytes.len() && there.iter().zip(self.bytes).enumerate().all(|(i, (a, b))| (a ^ b) & self.mask(i) == 0)
    }
}

/// Whether the last write `lw` left the bytes `held`: its `value after`, where it has one. The search was for fewer of them where only the first is followed.
fn leaves(lw: &J, held: Kept) -> bool {
    get_str(lw, "value_after").and_then(bytes_of_hex).is_none_or(|after| !after.is_empty() && after.len() <= held.bytes.len() && held.first(after.len()).is(&after))
}

impl Exec {
    /// Err, with the reason to stop, unless the last write `lw` left the bytes `held` and, for a read of what this program itself sent, they were there to
    /// be sent. Moves the cursor.
    pub(super) fn holds<'a>(&mut self, lw: &J, held: impl Into<Kept<'a>>) -> Result<(), String> {
        let held = held.into();
        if !leaves(lw, held) { return Err(MAY_NOT_BE.into()); }
        match (get(lw, "sent"), get(lw, "sender_last_write")) {
            (Some(sent), Some(before)) if get_str(lw, "kind") == Some("received") => self.held_at_send(sent, before, held),
            _ => Ok(()),
        }
    }

    /// The number `f`, whose size only its value says, in as many bytes of those that the store at `(n, k)` on thread `t` wrote to `addr` as are that number too.
    /// Those above the fewest can be another value's, as with a number of a text.
    pub(super) fn as_stored(&mut self, f: Followed, (n, k): (usize, u64), t: u32, addr: u64) -> Result<Followed, String> {
        self.reach(n, k)?;
        let (step, word) = self.step_here(t)?;
        let step = crate::explain::Step { word: word.unwrap_or(0), ..step };
        let wide = [8, 4, 2].into_iter().filter(|&size| size > f.size()).find_map(|size| {
            let slice::Live { reg: Reg::X(r), lo, .. } = slice::stored(&step, addr, size)? else { return None };
            let word = if r == 31 { 0 } else { step.x[usize::from(r)] } >> (8 * lo);
            f.in_more(&word.to_le_bytes()[..size as usize])
        });
        Ok(wide.unwrap_or(f))
    }

    /// The same of a send in this recording, `sent`: the bytes at its source, and the last write to them before it, `before`. Where that one was
    /// looked for with others beside them, what it left says nothing of these, and only the bytes at the source do.
    pub(super) fn held_at_send<'a>(&mut self, sent: &J, before: &J, held: impl Into<Kept<'a>>) -> Result<(), String> {
        let held = held.into();
        let held = if get(sent, "whole") == Some(&J::Bool(false)) { held.first(1) } else { held };
        let ((n, _), addr) = position_of(sent).zip(address_of(sent, "source_address")).ok_or_else(|| bug("a send has no position or no source"))?;
        self.park_before_event(n as usize)?;
        let mut there = self.sess().read_mem(addr, held.bytes.len());
        // The send itself can be the first to read a page of a system library, which is in memory once it has.
        if there.is_none() {
            self.reseek(n as usize, 0)?;
            there = self.sess().read_mem(addr, held.bytes.len());
        }
        let of_more = get_str(before, "value_after").is_some_and(|after| after.len() > 2 * held.bytes.len());
        if (of_more || leaves(before, held)) && there.is_some_and(|there| held.is(&there)) { Ok(()) } else { Err(MAY_NOT_BE.into()) }
    }

    /// The `len` bytes at `addr` that the instruction at the cursor loads, and how many steps it took to have them. A page of a system library is in memory
    /// once something has read it: where nothing had, the load is run first, which leaves the bytes as they were.
    pub(super) fn loaded(&mut self, addr: u64, len: usize) -> Result<(Option<Vec<u8>>, u64), String> {
        if let Some(there) = self.sess().read_mem(addr, len) { return Ok((Some(there), 0)); }
        self.sess_mut().step_insns(1)?;
        self.budget.borrow_mut().charge(1);
        Ok((self.sess().read_mem(addr, len), 1))
    }

    /// The same of `spots`, where a walk over the window of thread `t` that starts at `(n, k0)` followed the value through, and in how many bytes. One pass
    /// over the window.
    pub(super) fn held_at<'a>(&mut self, (n, k0, t): (usize, u64, u32), spots: impl Iterator<Item = (usize, Spot, u64)>, held: impl Into<Kept<'a>>) -> Result<(), String> {
        let held = held.into();
        let mut spots: Vec<(usize, Spot, u64)> = spots.collect();
        spots.sort_by_key(|(i, ..)| *i);
        let mut here = None;
        for (i, spot, size) in spots {
            let held = held.first(size as usize);
            let k = k0 + i as u64;
            match here {
                None => { self.reach(n, k)?; }
                Some(at) if at < k => { self.sess_mut().step_insns(k - at)?; self.budget.borrow_mut().charge(k - at); }
                Some(_) => {}
            }
            let (there, stepped) = match spot {
                Spot::Mem(addr) => self.loaded(addr, held.bytes.len())?,
                Spot::Reg(loc) => (self.sess().thread_ctx(t as usize).map(|ctx| {
                    let register = match loc.reg { Reg::X(31) => 0, Reg::X(r) => u128::from(ctx.regs.x[r as usize]), Reg::V(r) => ctx.fp[r as usize] };
                    register.to_le_bytes().into_iter().skip(loc.off as usize).take(held.bytes.len()).collect()
                }), 0),
            };
            // The session was stepped, and the cursor goes with it.
            self.k = here.map_or(k, |at: u64| at.max(k)) + stepped;
            here = Some(self.k);
            if !there.is_some_and(|there: Vec<u8>| held.is(&there)) { return Err(MAY_NOT_BE.into()); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explain::Loc;

    /// The value that `copychain` copies, and what it is not: its halves the other way round.
    const VALUE: [u8; 8] = [0, 0, 0, 0, 5, 0, 0, 0];
    const OTHER: [u8; 8] = [5, 0, 0, 0, 0, 0, 0, 0];

    /// A debugger on a recording of `copychain`, and the address of the last copy, which it writes out. The first is 8 bytes before that, and the
    /// value was 16 before.
    fn copychain(tag: &str) -> (Exec, u64) {
        let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::COPYCHAIN).unwrap());
        let trace = std::env::temp_dir().join(format!("retrace-held-{tag}-{}.bin", std::process::id()));
        retrace_core::record(&loaded, &trace).expect("record copychain");
        let mut e = Exec::new(&trace).unwrap();
        let (_, args) = e.syscall_event(1).unwrap();
        (e, args[1])
    }

    /// Of the number of a text, the bytes that hold it by themselves. Of any other value, all.
    #[test]
    fn the_first_bytes_of_a_number_can_hold_it() {
        let holding = |bytes: &[u8], of_text| [1, 2, 4, 8].into_iter().filter(|&size| Kept { bytes, cut: None, of_text, plain: false, below: false, typed: None }.holds(size)).collect::<Vec<_>>();
        assert_eq!(holding(&5u64.to_le_bytes(), Some(false)), [1, 2, 4, 8]);
        assert_eq!(holding(&300u32.to_le_bytes(), Some(false)), [2, 4], "and no more than there are");
        assert_eq!(holding(&(-5i32).to_le_bytes(), Some(true)), [1, 2, 4]);
        assert_eq!(holding(&200u32.to_le_bytes(), Some(true)), [2, 4], "whose first byte is -56");
        assert_eq!(holding(&5u64.to_le_bytes(), None), [8]);
    }

    /// Among the counts that are tried is always the fewest that holds the number, whose highest byte is its own: a store that wrote only what is above that one is
    /// another's. Of a number that needs three bytes four were the fewest that were tried, and the 0 in the fourth passed for a part of it.
    #[test]
    fn the_fewest_bytes_that_hold_a_number_are_among_those_tried() {
        let fewer = |bytes: &[u8], of_text| Kept { bytes, cut: None, of_text, plain: false, below: false, typed: None }.fewer();
        assert_eq!(fewer(&70001u32.to_le_bytes(), Some(false)), [3]);
        assert_eq!(fewer(&70001u64.to_le_bytes(), Some(false)), [4, 3]);
        for need in 1..=8 {
            let (least, most) = (1u64 << (8 * (need - 1)), u64::MAX >> (64 - 8 * need));
            for n in [least, most] {
                let tried = fewer(&n.to_le_bytes(), Some(false));
                assert_eq!(tried.last().copied().unwrap_or(8), need, "{n:#x}");
                assert!(tried.iter().all(|&n| n == need || n.is_power_of_two()), "{n:#x}: {tried:?}");
            }
        }
        assert_eq!(fewer(&(-70001i64).to_le_bytes(), Some(true)), [4, 3]);
        assert_eq!(fewer(&(-40000i32).to_le_bytes(), Some(true)), [3], "whose third byte is all sign, and in two it is 25536");
        assert_eq!(fewer(&5u64.to_le_bytes(), Some(false)), [4, 2, 1]);
        assert_eq!(fewer(&5u64.to_le_bytes(), None), [], "a type said how many it has");
    }

    fn not_held(r: Result<(), String>) -> bool { r == Err(MAY_NOT_BE.to_string()) }

    /// Each place that a walk can say the value was in, by its step in `copychain`, with the value and with another.
    #[test]
    fn a_spot_holds_the_value_or_the_chase_ends() {
        let (mut e, last) = copychain("spots");
        let reg = |reg, off| Spot::Reg(Loc { reg, off });
        for (i, spot, what) in [
            (7, Spot::Mem(last - 16), "the value, as the first load read it"), (8, reg(Reg::X(9), 0), "a general register that a move copied"),
            (9, reg(Reg::X(3), 0), "the one it was moved to"), (10, reg(Reg::V(1), 0), "a SIMD&FP register"), (11, Spot::Mem(last - 8), "the first copy"),
        ] {
            assert_eq!(e.held_at((1, 0, 0), [(i, spot, 8)].into_iter(), &VALUE), Ok(()), "{what}");
            assert!(not_held(e.held_at((1, 0, 0), [(i, spot, 8)].into_iter(), &OTHER)), "{what}");
        }
        // From a byte within, and before the instruction that put it there.
        assert_eq!(e.held_at((1, 0, 0), [(8, reg(Reg::X(9), 4), 4)].into_iter(), &[5, 0, 0, 0]), Ok(()));
        assert!(not_held(e.held_at((1, 0, 0), [(10, reg(Reg::V(1), 4), 4)].into_iter(), &[0, 0, 0, 0])));
        assert!(not_held(e.held_at((1, 0, 0), [(9, Spot::Mem(last - 8), 8)].into_iter(), &VALUE)), "before the first copy");
        // One of several, in whatever order they come.
        let spots = [(11, Spot::Mem(last - 8), 8), (8, reg(Reg::X(9), 0), 8), (7, Spot::Mem(last - 16), 8)];
        assert_eq!(e.held_at((1, 0, 0), spots.into_iter(), &VALUE), Ok(()));
        assert!(not_held(e.held_at((1, 0, 0), spots.into_iter().chain([(6, Spot::Mem(last - 16), 8)]), &VALUE)), "before it was stored");
        // In as many bytes as the walk says: it was widened after that.
        assert_eq!(e.held_at((1, 0, 0), [(9, reg(Reg::X(3), 0), 4), (11, Spot::Mem(last - 8), 8)].into_iter(), &VALUE), Ok(()));
        assert_eq!(e.held_at((1, 0, 0), [(8, reg(Reg::X(9), 0), 4)].into_iter(), &[0, 0, 0, 0, 9, 9, 9, 9]), Ok(()));
    }

    /// The chase from the last copy goes back to the first store of the value, and nowhere when what it is told to follow is not what was copied.
    #[test]
    fn a_chase_of_what_was_not_copied_says_nothing() {
        let (mut e, last) = copychain("chase");
        let Chase::Origin(o) = e.chase_value(1, 12, 0, last, &VALUE, 0) else { panic!("the value was copied") };
        assert_eq!((o.address, position_of(&o.last_write), o.stopped), (last - 16, Some((1, 6)), None));
        assert!(matches!(e.chase_value(1, 12, 0, last, &OTHER, 0), Chase::Stuck(why) if why == MAY_NOT_BE));
        // The store of the value itself: the register that it was computed in.
        assert!(matches!(e.chase_value(1, 6, 0, last - 16, &VALUE, 0), Chase::Computed { pos: (1, 5), .. }));
        assert!(matches!(e.chase_value(1, 6, 0, last - 16, &OTHER, 0), Chase::Stuck(why) if why == MAY_NOT_BE));
        // The next copy is of what nothing wrote: only the place that the walk ends at says what it was.
        let Chase::Origin(o) = e.chase_value(1, 14, 0, last + 8, &[7, 0, 0, 0, 0, 0, 0, 0], 0) else { panic!("the number was copied") };
        assert_eq!((o.address, get(&o.last_write, "found")), (last + 16, Some(&J::Bool(false))));
        assert!(matches!(e.chase_value(1, 14, 0, last + 8, &VALUE, 0), Chase::Stuck(why) if why == MAY_NOT_BE));
    }

    /// The last write must have left the value: all of it, or as much as was asked about. One with no `value after` says nothing against it.
    #[test]
    fn a_last_write_left_the_value_or_was_not_the_last() {
        let lw = |after: J| J::Obj(vec![("kind", J::Str("store".into())), ("value_after", after)]);
        let hex = |s: &str| J::Str(s.into());
        let leaves = |lw: &J, held: &[u8]| super::leaves(lw, held.into());
        assert!(leaves(&lw(hex("0000000005000000")), &VALUE) && leaves(&lw(hex("00")), &VALUE) && leaves(&lw(J::Null), &VALUE) && leaves(&J::Null, &VALUE));
        assert!(!leaves(&lw(hex("0500000000000000")), &VALUE) && !leaves(&lw(hex("05")), &VALUE) && !leaves(&lw(hex("")), &VALUE));
        assert!(!leaves(&lw(hex("0000000005000000")), &VALUE[..4]), "more than is followed");
        // Of a value of 3 bits, the third to the fifth, only those are asked about.
        let kept = Kept { cut: Some(Bits { first: 2, width: 3 }), ..(&[0x0c]).into() };
        assert!(super::leaves(&lw(hex("ef")), kept) && !super::leaves(&lw(hex("1c")), kept));
    }

    /// The bits of each byte that are followed, and those of some of the bytes.
    #[test]
    fn the_bits_that_are_followed_lie_in_their_bytes() {
        let kept = Kept { cut: Some(Bits { first: 5, width: 12 }), ..(&[0, 0, 0]).into() };
        assert_eq!([0, 1, 2].map(|i| kept.mask(i)), [0xe0, 0xff, 1]);
        assert_eq!([kept.bits_of(0, 2), kept.bits_of(0, 0), kept.bits_of(1, 1), kept.bits_of(1, 2)],
                   [Some(Bits { first: 5, width: 12 }), Some(Bits { first: 5, width: 3 }), None, Some(Bits { first: 0, width: 9 })]);
        assert_eq!((Kept::from(&[1, 2]).mask(1), Kept::from(&[1, 2]).bits_of(0, 1)), (0xff, None));
    }

    /// What was sent lay at the send's source: `copychain`'s write is the send.
    #[test]
    fn what_was_sent_was_there_to_be_sent() {
        let (mut e, last) = copychain("sent");
        let sent = |addr: u64, whole: bool| {
            let mut v = vec![("position", J::Arr(vec![J::UInt(2), J::UInt(0)])), ("source_address", J::Str(format!("{addr:#x}")))];
            if !whole { v.push(("whole", J::Bool(false))); }
            J::Obj(v)
        };
        let before = |after: &str| J::Obj(vec![("kind", J::Str("store".into())), ("value_after", J::Str(after.into()))]);
        let (right, wrong) = (before("0000000005000000"), before("0500000000000000"));
        assert_eq!(e.held_at_send(&sent(last, true), &right, &VALUE), Ok(()));
        assert!(not_held(e.held_at_send(&sent(last + 4, true), &right, &VALUE)), "another place");
        assert!(not_held(e.held_at_send(&sent(last, true), &wrong, &VALUE)), "another write");
        assert_eq!(e.held_at_send(&sent(last + 4, false), &before("05"), &OTHER), Ok(()), "of what more than one send sent, the first byte");
        // Of the last write to more bytes than are followed, only what lay there says that they were sent.
        assert_eq!(e.held_at_send(&sent(last, true), &wrong, &VALUE[..4]), Ok(()));
        assert!(not_held(e.held_at_send(&sent(last + 4, true), &wrong, &VALUE[..4])));
        // Through the report of the read that got it. Another program's send is in another recording, where this one's memory says nothing.
        let read = |kind: &str, sent: J| J::Obj(vec![("kind", J::Str(kind.into())), ("value_after", J::Str("0000000005000000".into())), ("sent", sent), ("sender_last_write", right.clone())]);
        assert_eq!(e.holds(&read("received", sent(last, true)), &VALUE), Ok(()));
        assert!(not_held(e.holds(&read("received", sent(last + 4, true)), &VALUE)) && not_held(e.holds(&read("received", sent(last, true)), &OTHER)));
        assert_eq!(e.holds(&read("syscall", sent(last + 4, true)), &VALUE), Ok(()));
        assert!(not_held(e.holds(&read("syscall", sent(last, true)), &OTHER)), "but the read left the value");
    }

    #[test]
    fn why_a_leg_ended_is_said_where_there_is_no_line_and_wherever_the_value_was_not() {
        let lw = |file: J| J::Obj(vec![("file", file)]);
        assert!(says_why("any", &lw(J::Null)) && says_why("any", &J::Null) && !says_why("any", &lw(J::Str("a.rs".into()))));
        assert!(says_why(MAY_NOT_BE, &lw(J::Str("a.rs".into()))));
        // A store behind the one that is named can be the one that did not cover it.
        let some = J::Obj(vec![("file", J::Str("a.rs".into())), ("whole", J::Bool(false))]);
        assert!(says_why(NOT_COVERED, &some) && !says_why(NOT_COVERED, &lw(J::Str("a.rs".into()))) && !says_why("any", &some));
    }
}
