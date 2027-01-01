//! Pages that a recording holds once.
//!
//! A program that maps a file gets its pages through a recorded call, and dyld, node and CPython map the same files again and again: of the 328 MiB
//! that `node -e 'console.log(1)'` gets that way, 218 are pages that came before. So a record whose regions have whole pages in them is written
//! packed: the event without those regions' bytes, a table that says where in the file each run of bytes lies, and then the bytes that weren't in the
//! file before. A page of zeros isn't written at all. Reading puts the same event together again, so nothing above `Writer` and `Reader` sees this.
//!
//! A place in the table is always earlier in the file than the end of its own record. So a recording that was cut off is good up to its last whole
//! record, as it always was, and each record's checksum covers every byte once.

use crate::{digest, Event, Region};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What is looked for again: a page of the program's memory.
const PAGE: usize = 16384;

/// `len` bytes of a region. They lie at `from` in the file, or are zeros where `from` is 0: a file begins with its magic.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
struct Run { from: u64, len: u64 }

/// The runs that region `region` of the event is made of, in order.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct Packed { region: u32, runs: Vec<Run> }

/// Where in the file each page is that was written whole, by its digest.
#[derive(Default)]
pub struct Pages(HashMap<[u8; 16], u64>);

/// A region's number in its event, and its bytes.
type Big<'a> = (u32, &'a [u8]);

/// The event without the bytes of the regions that are worth it, and those regions.
fn split(e: &Event) -> Option<(Event, Vec<Big<'_>>)> {
    let regions = match e { Event::Snapshot { mem, .. } => mem, Event::Syscall { writes, .. } => writes, _ => return None };
    let big: Vec<Big> = regions.iter().enumerate().filter(|(_, r)| r.bytes.len() >= PAGE).map(|(i, r)| (i as u32, r.bytes.as_slice())).collect();
    if big.is_empty() { return None; }
    let left = regions.iter().map(|r| Region { ipa: r.ipa, bytes: if r.bytes.len() >= PAGE { Vec::new() } else { r.bytes.clone() } }).collect();
    let rest = match e {
        Event::Snapshot { regs, .. } => Event::Snapshot { regs: regs.clone(), mem: left },
        Event::Syscall { num, args, ret, ret1, err, thread, clock, net, .. } => Event::Syscall {
            num: *num, args: *args, ret: *ret, ret1: *ret1, err: *err, writes: left, thread: *thread, clock: *clock, net: net.clone() },
        _ => unreachable!("only these two have regions here"),
    };
    Some((rest, big))
}

impl Pages {
    /// The packed body of `e`'s record, if it is to have one. The body begins at `at` in the file.
    pub fn pack(&mut self, e: &Event, at: u64) -> Option<Vec<u8>> {
        let (rest, big) = split(e)?;
        // The new bytes, and the runs with the place in them for a place in the file (`NEW` tells them apart), which is known when the table is done.
        const NEW: u64 = 1 << 63;
        let (mut new, mut fresh) = (Vec::new(), Vec::new());
        let mut table: Vec<Packed> = big.iter().map(|(region, bytes)| {
            let mut runs: Vec<Run> = Vec::new();
            for page in bytes.chunks(PAGE) {
                let d = digest(page);
                let from = if d == [0; 16] { 0 } else if let Some(at) = self.0.get(&d).filter(|_| page.len() == PAGE) { *at } else {
                    let from = NEW | new.len() as u64;
                    if page.len() == PAGE { self.0.insert(d, from); fresh.push(d); }
                    new.extend_from_slice(page);
                    from
                };
                match runs.last_mut() {
                    Some(r) if if r.from == 0 { from == 0 } else { from == r.from + r.len } => r.len += page.len() as u64,
                    _ => runs.push(Run { from, len: page.len() as u64 }),
                }
            }
            Packed { region: *region, runs }
        }).collect();
        let mut body = bincode::serialize(&rest).expect("serialize event");
        // Every number has a fixed width, so the table is as long now as with the right places in it.
        let start = at + body.len() as u64 + bincode::serialized_size(&table).expect("size the table");
        let place = |from: &mut u64| if *from & NEW != 0 { *from = (*from & !NEW) + start };
        for r in table.iter_mut().flat_map(|p| &mut p.runs) { place(&mut r.from); }
        for d in fresh { place(self.0.get_mut(&d).expect("just put there")); }
        bincode::serialize_into(&mut body, &table).expect("serialize the table");
        debug_assert_eq!(at + body.len() as u64, start);
        body.extend_from_slice(&new);
        Some(body)
    }
}

/// The event of the packed record whose body is `file[start..end]`, or `None` where the table names a place that can't be.
pub fn unpack(file: &[u8], start: usize, end: usize) -> Option<Event> {
    let mut body = &file[start..end];
    let mut e: Event = bincode::deserialize_from(&mut body).ok()?;
    let table: Vec<Packed> = bincode::deserialize_from(&mut body).ok()?;
    let regions = match &mut e { Event::Snapshot { mem, .. } => mem, Event::Syscall { writes, .. } => writes, _ => return None };
    for p in table {
        let bytes = &mut regions.get_mut(p.region as usize)?.bytes;
        let held = |r: &Run| file[..end].get(r.from as usize..r.from.checked_add(r.len)? as usize);
        // Every place first, so that no memory is asked for by a length that can't be.
        let mut all = 0u64;
        for r in &p.runs { if r.from != 0 { held(r)?; } all = all.checked_add(r.len)?; }
        bytes.try_reserve_exact(all as usize).ok()?;
        for r in &p.runs {
            if r.from == 0 { bytes.resize(bytes.len() + r.len as usize, 0); } else { bytes.extend_from_slice(held(r)?); }
        }
    }
    Some(e)
}
