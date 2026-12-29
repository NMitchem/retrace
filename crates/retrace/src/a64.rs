//! A small A64 decoder: only the instructions that move a value between a register and memory, or from one
//! register to another. `explain` follows a value backwards through them. Everything else decodes as `Other`.
//! The acquire loads and release stores of one register (`ldar`, `ldapr`, `ldapur`, `stlr`, `stlur`) are loads and
//! stores here: the ordering they ask of other cores does not change where the bytes go. The exclusive and
//! read-modify-write forms are not, and are `Other`.

/// A register: `X(0..=30)`, with 31 the stack pointer or the zero register by context; or SIMD&FP `V(0..=31)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg { X(u8), V(u8) }

/// How a load or store forms its address from its base register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addr {
    /// `[base, #imm]`
    Imm(i64),
    /// `[base, rm{, extend #shift}]`: `extend` is the instruction's option field (2 UXTW, 3 LSL, 6 SXTW, 7 SXTX).
    Reg { rm: u8, shift: u8, extend: u8 },
    /// `[base, #imm]!`: the base is updated first.
    PreIndex(i64),
    /// `[base], #imm`: the base is updated after.
    PostIndex(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Insn {
    /// Each register with the number of bytes it takes from memory, in address order.
    Load { regs: Vec<(Reg, u8)>, base: u8, addr: Addr },
    Store { regs: Vec<(Reg, u8)>, base: u8, addr: Addr },
    /// `rd` receives the low `bytes` of `rm`, and zeros above them.
    Mov { rd: Reg, rm: Reg, bytes: u8 },
    Other,
}

/// The low `bits` of `v` as a signed number.
pub fn sext(v: u32, bits: u32) -> i64 { (i64::from(v) << (64 - bits)) >> (64 - bits) }

pub fn decode(w: u32) -> Insn {
    if let Some(i) = decode_mov(w) { return i; }
    if let Some(i) = decode_ordered(w) { return i; }
    if (w >> 25) & 1 == 0 {
        match (w >> 27) & 7 {
            0b101 => if let Some(i) = decode_pair(w) { return i; },
            0b111 => if let Some(i) = decode_single(w) { return i; },
            _ => {}
        }
    }
    Insn::Other
}

fn decode_mov(w: u32) -> Option<Insn> {
    let (rd, rn, rm) = ((w & 31) as u8, ((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8);
    // As wide as the general register, in the moves that have one.
    let bytes = if w >> 31 == 1 { 8 } else { 4 };
    // ORR Rd, ZR, Rm (the 64-bit and 32-bit forms), shift 0.
    if w & 0xffe0_ffe0 == 0xaa00_03e0 || w & 0xffe0_ffe0 == 0x2a00_03e0 {
        return (rd != 31 && rm != 31).then_some(Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rm), bytes });
    }
    // ADD Rd, Rn, #0 (a move to or from SP).
    if w & 0xffc0_0000 == 0x9100_0000 && (w >> 10) & 0xfff == 0 {
        return Some(Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rn), bytes });
    }
    // FMOV Dd, Dn and FMOV Sd, Sn.
    if w & 0xffff_fc00 == 0x1e60_4000 || w & 0xffff_fc00 == 0x1e20_4000 {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::V(rn), bytes: if w & 0x0040_0000 != 0 { 8 } else { 4 } });
    }
    // MOV Vd.16B, Vn.16B and the 8B form (ORR with both sources the same).
    if (w & 0xbfe0_fc00 == 0x0ea0_1c00) && rm == rn {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::V(rn), bytes: if w & 0x4000_0000 != 0 { 16 } else { 8 } });
    }
    // FMOV between a general and a SIMD&FP register, both sizes.
    if w & 0xffff_fc00 == 0x9e66_0000 || w & 0xffff_fc00 == 0x1e26_0000 {
        return Some(Insn::Mov { rd: Reg::X(rd), rm: Reg::V(rn), bytes });
    }
    if w & 0xffff_fc00 == 0x9e67_0000 || w & 0xffff_fc00 == 0x1e27_0000 {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::X(rn), bytes });
    }
    None
}

/// `ldar` and `stlr`, `ldapr` (byte to doubleword), and `ldapur` and `stlur`, which take a 9-bit offset. The signed
/// forms of `ldapur` (`ldapursw`) and the exclusive and limited-ordering forms are not decoded.
fn decode_ordered(w: u32) -> Option<Insn> {
    let (rt, rn) = ((w & 31) as u8, ((w >> 5) & 31) as u8);
    let one = vec![(Reg::X(rt), 1u8 << (w >> 30))];
    let (load, addr) = if w & 0x3fbf_fc00 == 0x089f_fc00 {
        ((w >> 22) & 1 == 1, Addr::Imm(0)) // ldar, stlr
    } else if w & 0x3fff_fc00 == 0x38bf_c000 {
        (true, Addr::Imm(0)) // ldapr
    } else if w & 0x3f20_0c00 == 0x1900_0000 && (w >> 22) & 3 < 2 {
        ((w >> 22) & 3 == 1, Addr::Imm(sext((w >> 12) & 0x1ff, 9))) // stlur, ldapur
    } else {
        return None;
    };
    Some(if load { Insn::Load { regs: one, base: rn, addr } } else { Insn::Store { regs: one, base: rn, addr } })
}

fn decode_pair(w: u32) -> Option<Insn> {
    let (opc, v, ty, l) = (w >> 30, (w >> 26) & 1, (w >> 23) & 3, (w >> 22) & 1);
    let (rt, rn, rt2) = ((w & 31) as u8, ((w >> 5) & 31) as u8, ((w >> 10) & 31) as u8);
    let (bytes, mk): (u8, fn(u8) -> Reg) = match (v, opc) {
        (0, 0) | (0, 1) => (4, Reg::X),
        (0, 2) => (8, Reg::X),
        (1, 0) => (4, Reg::V),
        (1, 1) => (8, Reg::V),
        (1, 2) => (16, Reg::V),
        _ => return None,
    };
    if v == 0 && opc == 1 && l == 0 { return None; } // STGP, not a pair store
    let off = sext((w >> 15) & 0x7f, 7) * i64::from(bytes);
    let addr = match ty { 0 | 2 => Addr::Imm(off), 1 => Addr::PostIndex(off), _ => Addr::PreIndex(off) };
    let regs = vec![(mk(rt), bytes), (mk(rt2), bytes)];
    Some(if l == 1 { Insn::Load { regs, base: rn, addr } } else { Insn::Store { regs, base: rn, addr } })
}

fn decode_single(w: u32) -> Option<Insn> {
    let (size, v, opc) = (w >> 30, (w >> 26) & 1, (w >> 22) & 3);
    let (rt, rn) = ((w & 31) as u8, ((w >> 5) & 31) as u8);
    // The access size, whether it loads, and the register file.
    let (bytes, load, reg): (u8, bool, Reg) = if v == 0 {
        match (size, opc) {
            (_, 0) => (1 << size, false, Reg::X(rt)),
            (_, 1) => (1 << size, true, Reg::X(rt)),
            (0 | 1, 2 | 3) | (2, 2) => (1 << size, true, Reg::X(rt)),
            _ => return None,
        }
    } else {
        match (size, opc) {
            (0..=3, 0) => (1 << size, false, Reg::V(rt)),
            (0..=3, 1) => (1 << size, true, Reg::V(rt)),
            (0, 2) => (16, false, Reg::V(rt)),
            (0, 3) => (16, true, Reg::V(rt)),
            _ => return None,
        }
    };
    let log = bytes.trailing_zeros() as u8;
    let addr = if (w >> 24) & 1 == 1 {
        Addr::Imm(i64::from((w >> 10) & 0xfff) << log)
    } else if (w >> 21) & 1 == 1 {
        if (w >> 10) & 3 != 2 { return None; }
        Addr::Reg { rm: ((w >> 16) & 31) as u8, shift: if (w >> 12) & 1 == 1 { log } else { 0 }, extend: ((w >> 13) & 7) as u8 }
    } else {
        let imm = sext((w >> 12) & 0x1ff, 9);
        match (w >> 10) & 3 { 0 => Addr::Imm(imm), 1 => Addr::PostIndex(imm), 3 => Addr::PreIndex(imm), _ => return None }
    };
    let regs = vec![(reg, bytes)];
    Some(if load { Insn::Load { regs, base: rn, addr } } else { Insn::Store { regs, base: rn, addr } })
}

/// The address of the first register's bytes, given the registers before the instruction (`x[0..=30]`, `x[31]` the
/// stack pointer). A pair's second register follows at `+bytes`.
pub fn effective_address(i: &Insn, x: &[u64; 32]) -> Option<u64> {
    let (Insn::Load { base, addr, .. } | Insn::Store { base, addr, .. }) = i else { return None };
    let b = *x.get(*base as usize)?;
    Some(match *addr {
        Addr::Imm(o) | Addr::PreIndex(o) => b.wrapping_add(o as u64),
        Addr::PostIndex(_) => b,
        Addr::Reg { rm, shift, extend } => {
            let r = if rm == 31 { 0 } else { *x.get(rm as usize)? };
            let ext = match extend { 2 => r & 0xffff_ffff, 6 => r as u32 as i32 as i64 as u64, _ => r };
            b.wrapping_add(ext << shift)
        }
    })
}

/// Which bytes of the destination a lane move writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fills {
    /// The lane that starts at this byte. The rest of the register stays as it was.
    Lane(u8),
    /// Each lane of the first 8 or 16 bytes. The rest is zero.
    Every(u8),
    /// The lowest bytes. The rest is zero.
    Low,
    /// The lowest bytes, and the sign above them up to this many bytes. The rest is zero.
    Signed(u8),
}

/// A move of the `size` bytes of `rn` that start at byte `from`: a lane, or the low bytes of a general register, whose register 31 is the zero register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneMove { pub rd: Reg, pub rn: Reg, pub from: u8, pub size: u8, pub fills: Fills }

/// `ins`, `dup`, `umov`, `smov`, and `fmov` to and from the upper half of a SIMD&FP register. `decode` has none of them.
pub fn lane_move(w: u32) -> Option<LaneMove> {
    let (rd, rn, imm5, filled) = ((w & 31) as u8, ((w >> 5) & 31) as u8, (w >> 16) & 31, if (w >> 30) & 1 == 1 { 16 } else { 8 });
    if w & 0xffff_fc00 == 0x9eae_0000 { return Some(LaneMove { rd: Reg::X(rd), rn: Reg::V(rn), from: 8, size: 8, fills: Fills::Low }); }
    if w & 0xffff_fc00 == 0x9eaf_0000 { return Some(LaneMove { rd: Reg::V(rd), rn: Reg::X(rn), from: 0, size: 8, fills: Fills::Lane(8) }); }
    // The lowest bit set in imm5 is the size of a lane, and the bits above it are which one.
    let log = imm5.trailing_zeros();
    if log > 3 { return None; }
    let (size, lane) = (1 << log, (imm5 >> (log + 1) << log) as u8);
    let (rd, rn, from, fills) = match (w & 0xbfe0_fc00, filled) {
        (0x0e00_1c00, 16) => (Reg::V(rd), Reg::X(rn), 0, Fills::Lane(lane)), // ins from a general register
        (0x0e00_3c00, _) if (filled == 16) == (size == 8) => (Reg::X(rd), Reg::V(rn), lane, Fills::Low), // umov
        (0x0e00_2c00, _) if size < filled / 2 => (Reg::X(rd), Reg::V(rn), lane, Fills::Signed(filled / 2)), // smov
        (0x0e00_0c00, _) if size < filled => (Reg::V(rd), Reg::X(rn), 0, Fills::Every(filled)), // dup of a general register
        (0x0e00_0400, _) if size < filled => (Reg::V(rd), Reg::V(rn), lane, Fills::Every(filled)), // dup of a lane
        (0x1e00_0400, 16) => (Reg::V(rd), Reg::V(rn), lane, Fills::Low), // the scalar dup
        _ if w & 0xffe0_8400 == 0x6e00_0400 => (Reg::V(rd), Reg::V(rn), ((w >> 11) & 0xf >> log << log) as u8, Fills::Lane(lane)), // ins of a lane
        _ => return None,
    };
    Some(LaneMove { rd, rn, from, size, fills })
}

/// A load or store of structures: `regs` registers from `Rt` up, and `bytes` of memory at the base register's address. `lane`: the first byte and the size of
/// the lane it loads or stores of each, with the rest of the register left as it was; without one it is the whole register, or its lower half and a load zeroes
/// the upper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Structures { pub load: bool, pub regs: u8, pub lane: Option<(u8, u8)>, pub bytes: u8 }

/// `ld1` to `ld4` and `st1` to `st4`, and `ld1r` to `ld4r`, which fill every lane. `decode` has none of them.
pub fn structures(w: u32) -> Option<Structures> {
    let (upper, op, size) = ((w >> 30) & 1, (w >> 12) & 0xf, (w >> 10) & 3);
    let load = (w >> 22) & 1 == 1;
    if w & 0xbf00_0000 == 0x0c00_0000 {
        let regs = match op { 0b0111 => 1, 0b1000 | 0b1010 => 2, 0b0100 | 0b0110 => 3, 0b0000 | 0b0010 => 4, _ => return None };
        return Some(Structures { load, regs, lane: None, bytes: regs << (3 + upper) });
    }
    if w & 0xbf00_0000 != 0x0d00_0000 { return None; }
    let regs = ((op & 2) | ((w >> 21) & 1)) as u8 + 1;
    // Q, S and the size field are the lane's number in bytes; a size that has no use for the lowest of them says more of itself there.
    let (log, lane) = match op >> 2 { 2 if size & 1 == 1 => (3, true), 3 => (size, false), log => (log, true) };
    let first = ((upper << 3 | (op & 1) << 2 | size) >> log << log) as u8;
    Some(Structures { load, regs, lane: lane.then_some((first, 1 << log)), bytes: regs << log })
}

/// Whether the instruction also writes its base register.
pub fn writes_back(i: &Insn) -> bool {
    matches!(i, Insn::Load { addr: Addr::PreIndex(_) | Addr::PostIndex(_), .. } | Insn::Store { addr: Addr::PreIndex(_) | Addr::PostIndex(_), .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Reg::{V, X};

    fn one(r: Reg, b: u8) -> Vec<(Reg, u8)> { vec![(r, b)] }
    fn xs() -> [u64; 32] {
        let mut x = [0u64; 32];
        for (i, v) in x.iter_mut().enumerate() { *v = 0x1000 * (i as u64 + 1); }
        x
    }

    #[test]
    fn loads_and_stores() {
        // Each word beside the assembly that clang produced it from.
        assert_eq!(decode(0xf9400d00), Insn::Load { regs: one(X(0), 8), base: 8, addr: Addr::Imm(24) }); // ldr x0, [x8, #24]
        assert_eq!(decode(0xb85fc3a9), Insn::Load { regs: one(X(9), 4), base: 29, addr: Addr::Imm(-4) }); // ldur w9, [x29, #-4]
        assert_eq!(decode(0xf8637841), Insn::Load { regs: one(X(1), 8), base: 2, addr: Addr::Reg { rm: 3, shift: 3, extend: 3 } }); // ldr x1, [x2, x3, lsl #3]
        assert_eq!(decode(0xf8635841), Insn::Load { regs: one(X(1), 8), base: 2, addr: Addr::Reg { rm: 3, shift: 3, extend: 2 } }); // ldr x1, [x2, w3, uxtw #3]
        assert_eq!(decode(0xa8c17bfd), Insn::Load { regs: vec![(X(29), 8), (X(30), 8)], base: 31, addr: Addr::PostIndex(16) }); // ldp x29, x30, [sp], #16
        assert_eq!(decode(0xa9bf7bfd), Insn::Store { regs: vec![(X(29), 8), (X(30), 8)], base: 31, addr: Addr::PreIndex(-16) }); // stp x29, x30, [sp, #-16]!
        assert_eq!(decode(0xf90007e0), Insn::Store { regs: one(X(0), 8), base: 31, addr: Addr::Imm(8) }); // str x0, [sp, #8]
        assert_eq!(decode(0xf81f03a8), Insn::Store { regs: one(X(8), 8), base: 29, addr: Addr::Imm(-16) }); // stur x8, [x29, #-16]
        assert_eq!(decode(0xf900001f), Insn::Store { regs: one(X(31), 8), base: 0, addr: Addr::Imm(0) }); // str xzr, [x0]
        assert_eq!(decode(0xf8408c20), Insn::Load { regs: one(X(0), 8), base: 1, addr: Addr::PreIndex(8) }); // ldr x0, [x1, #8]!
        assert_eq!(decode(0xb81fc483), Insn::Store { regs: one(X(3), 4), base: 4, addr: Addr::PostIndex(-4) }); // str w3, [x4], #-4
        assert_eq!(decode(0x39400c20), Insn::Load { regs: one(X(0), 1), base: 1, addr: Addr::Imm(3) }); // ldrb w0, [x1, #3]
        assert_eq!(decode(0x79400420), Insn::Load { regs: one(X(0), 2), base: 1, addr: Addr::Imm(2) }); // ldrh w0, [x1, #2]
        assert_eq!(decode(0x39800020), Insn::Load { regs: one(X(0), 1), base: 1, addr: Addr::Imm(0) }); // ldrsb x0, [x1]
        assert_eq!(decode(0x79c00020), Insn::Load { regs: one(X(0), 2), base: 1, addr: Addr::Imm(0) }); // ldrsh w0, [x1]
        assert_eq!(decode(0xb9800420), Insn::Load { regs: one(X(0), 4), base: 1, addr: Addr::Imm(4) }); // ldrsw x0, [x1, #4]
        assert_eq!(decode(0x39000422), Insn::Store { regs: one(X(2), 1), base: 1, addr: Addr::Imm(1) }); // strb w2, [x1, #1]
        assert_eq!(decode(0x79000422), Insn::Store { regs: one(X(2), 2), base: 1, addr: Addr::Imm(2) }); // strh w2, [x1, #2]
        assert_eq!(decode(0xa8010861), Insn::Store { regs: vec![(X(1), 8), (X(2), 8)], base: 3, addr: Addr::Imm(16) }); // stnp x1, x2, [x3, #16]
    }

    #[test]
    fn simd_and_fp() {
        assert_eq!(decode(0xad400420), Insn::Load { regs: vec![(V(0), 16), (V(1), 16)], base: 1, addr: Addr::Imm(0) }); // ldp q0, q1, [x1]
        assert_eq!(decode(0xad010400), Insn::Store { regs: vec![(V(0), 16), (V(1), 16)], base: 0, addr: Addr::Imm(32) }); // stp q0, q1, [x0, #32]
        assert_eq!(decode(0xac7f0c22), Insn::Load { regs: vec![(V(2), 16), (V(3), 16)], base: 1, addr: Addr::Imm(-32) }); // ldnp q2, q3, [x1, #-32]
        assert_eq!(decode(0xfd0007e0), Insn::Store { regs: one(V(0), 8), base: 31, addr: Addr::Imm(8) }); // str d0, [sp, #8]
        assert_eq!(decode(0x3cc10441), Insn::Load { regs: one(V(1), 16), base: 2, addr: Addr::PostIndex(16) }); // ldr q1, [x2], #16
        assert_eq!(decode(0xbd400441), Insn::Load { regs: one(V(1), 4), base: 2, addr: Addr::Imm(4) }); // ldr s1, [x2, #4]
        assert_eq!(decode(0x3d400041), Insn::Load { regs: one(V(1), 1), base: 2, addr: Addr::Imm(0) }); // ldr b1, [x2]
        assert_eq!(decode(0x7d400441), Insn::Load { regs: one(V(1), 2), base: 2, addr: Addr::Imm(2) }); // ldr h1, [x2, #2]
        assert_eq!(decode(0x2d010440), Insn::Store { regs: vec![(V(0), 4), (V(1), 4)], base: 2, addr: Addr::Imm(8) }); // stp s0, s1, [x2, #8]
        assert_eq!(decode(0x6d400440), Insn::Load { regs: vec![(V(0), 8), (V(1), 8)], base: 2, addr: Addr::Imm(0) }); // ldp d0, d1, [x2]
    }

    #[test]
    fn acquire_loads_and_release_stores() {
        let at = |base, imm| (base, Addr::Imm(imm));
        let load = |r, b, (base, addr)| Insn::Load { regs: one(X(r), b), base, addr };
        let store = |r, b, (base, addr)| Insn::Store { regs: one(X(r), b), base, addr };
        assert_eq!(decode(0xc8dffc20), load(0, 8, at(1, 0))); // ldar x0, [x1]
        assert_eq!(decode(0x88dffc20), load(0, 4, at(1, 0))); // ldar w0, [x1]
        assert_eq!(decode(0x48dffc20), load(0, 2, at(1, 0))); // ldarh w0, [x1]
        assert_eq!(decode(0x08dffc20), load(0, 1, at(1, 0))); // ldarb w0, [x1]
        assert_eq!(decode(0xc8dffc5f), load(31, 8, at(2, 0))); // ldar xzr, [x2]
        assert_eq!(decode(0xc89ffc20), store(0, 8, at(1, 0))); // stlr x0, [x1]
        assert_eq!(decode(0x889ffc09), store(9, 4, at(0, 0))); // stlr w9, [x0]
        assert_eq!(decode(0x489ffc20), store(0, 2, at(1, 0))); // stlrh w0, [x1]
        assert_eq!(decode(0x089ffc20), store(0, 1, at(1, 0))); // stlrb w0, [x1]
        assert_eq!(decode(0xc89ffc7f), store(31, 8, at(3, 0))); // stlr xzr, [x3]
        assert_eq!(decode(0xf8bfc020), load(0, 8, at(1, 0))); // ldapr x0, [x1]
        assert_eq!(decode(0xb8bfc020), load(0, 4, at(1, 0))); // ldapr w0, [x1]
        assert_eq!(decode(0x78bfc020), load(0, 2, at(1, 0))); // ldaprh w0, [x1]
        assert_eq!(decode(0x38bfc020), load(0, 1, at(1, 0))); // ldaprb w0, [x1]
        assert_eq!(decode(0xd9410020), load(0, 8, at(1, 16))); // ldapur x0, [x1, #16]
        assert_eq!(decode(0x995fc020), load(0, 4, at(1, -4))); // ldapur w0, [x1, #-4]
        assert_eq!(decode(0x59402020), load(0, 2, at(1, 2))); // ldapurh w0, [x1, #2]
        assert_eq!(decode(0x19401020), load(0, 1, at(1, 1))); // ldapurb w0, [x1, #1]
        assert_eq!(decode(0xd900810a), store(10, 8, at(8, 8))); // stlur x10, [x8, #8]
        assert_eq!(decode(0x991f8041), store(1, 4, at(2, -8))); // stlur w1, [x2, #-8]
        assert_eq!(decode(0x59000041), store(1, 2, at(2, 0))); // stlurh w1, [x2]
        assert_eq!(decode(0x19003041), store(1, 1, at(2, 3))); // stlurb w1, [x2, #3]
        assert_eq!(effective_address(&decode(0xd9410020), &xs()), Some(0x2000 + 16)); // ldapur x0, [x1, #16]
    }

    #[test]
    fn the_exclusive_and_read_modify_write_forms_are_not_loads_and_stores() {
        for (w, asm) in [
            (0xc85ffc20u32, "ldaxr x0, [x1]"), (0xc85f7c20, "ldxr x0, [x1]"), (0xc8027c20, "stxr w2, x0, [x1]"),
            (0xc802fc20, "stlxr w2, x0, [x1]"), (0xc8df7c20, "ldlar x0, [x1]"), (0xc89f7c20, "stllr x0, [x1]"),
            (0x88a07c41, "cas w0, w1, [x2]"), (0x48207c82, "casp x0, x1, x2, x3, [x4]"), (0xc8250440, "stxp w5, x0, x1, [x2]"),
            (0xc87f0440, "ldxp x0, x1, [x2]"), (0xf8208041, "swp x0, x1, [x2]"), (0xb8200041, "ldadd w0, w1, [x2]"),
            (0x99800020, "ldapursw x0, [x1]"), (0x19800020, "ldapursb x0, [x1]"),
        ] {
            assert_eq!(decode(w), Insn::Other, "{asm}");
        }
    }

    #[test]
    fn moves() {
        assert_eq!(decode(0xaa0903e0), Insn::Mov { rd: X(0), rm: X(9), bytes: 8 }); // mov x0, x9
        assert_eq!(decode(0x2a0903e0), Insn::Mov { rd: X(0), rm: X(9), bytes: 4 }); // mov w0, w9
        assert_eq!(decode(0x910003fd), Insn::Mov { rd: X(29), rm: X(31), bytes: 8 }); // mov x29, sp
        assert_eq!(decode(0x1e604020), Insn::Mov { rd: V(0), rm: V(1), bytes: 8 }); // fmov d0, d1
        assert_eq!(decode(0x1e204020), Insn::Mov { rd: V(0), rm: V(1), bytes: 4 }); // fmov s0, s1
        assert_eq!(decode(0x4ea11c20), Insn::Mov { rd: V(0), rm: V(1), bytes: 16 }); // mov v0.16b, v1.16b
        assert_eq!(decode(0x0ea11c20), Insn::Mov { rd: V(0), rm: V(1), bytes: 8 }); // mov v0.8b, v1.8b
        assert_eq!(decode(0x9e660020), Insn::Mov { rd: X(0), rm: V(1), bytes: 8 }); // fmov x0, d1
        assert_eq!(decode(0x1e260020), Insn::Mov { rd: X(0), rm: V(1), bytes: 4 }); // fmov w0, s1
        assert_eq!(decode(0x9e670020), Insn::Mov { rd: V(0), rm: X(1), bytes: 8 }); // fmov d0, x1
        assert_eq!(decode(0x1e270020), Insn::Mov { rd: V(0), rm: X(1), bytes: 4 }); // fmov s0, w1
    }

    #[test]
    fn moves_of_a_lane() {
        // Each word beside the assembly that clang produced it from.
        let of = |rd, rn, from, size, fills| Some(LaneMove { rd, rn, from, size, fills });
        for (w, want, asm) in [
            (0x4e071d00u32, of(V(0), X(8), 0, 1, Fills::Lane(3)), "ins v0.b[3], w8"), (0x4e0a1d00, of(V(0), X(8), 0, 2, Fills::Lane(4)), "ins v0.h[2], w8"),
            (0x4e0c1d00, of(V(0), X(8), 0, 4, Fills::Lane(4)), "ins v0.s[1], w8"), (0x4e181d00, of(V(0), X(8), 0, 8, Fills::Lane(8)), "ins v0.d[1], x8"),
            (0x4e181fe0, of(V(0), X(31), 0, 8, Fills::Lane(8)), "ins v0.d[1], xzr"), (0x9eaf0100, of(V(0), X(8), 0, 8, Fills::Lane(8)), "fmov v0.d[1], x8"),
            (0x6e072c20, of(V(0), V(1), 5, 1, Fills::Lane(3)), "ins v0.b[3], v1.b[5]"), (0x6e0a7420, of(V(0), V(1), 14, 2, Fills::Lane(4)), "ins v0.h[2], v1.h[7]"),
            (0x6e0a7c20, of(V(0), V(1), 14, 2, Fills::Lane(4)), "the same with the bit set that a lane of two bytes has no use for"),
            (0x6e0c4420, of(V(0), V(1), 8, 4, Fills::Lane(4)), "ins v0.s[1], v1.s[2]"), (0x6e180420, of(V(0), V(1), 0, 8, Fills::Lane(8)), "ins v0.d[1], v1.d[0]"),
            (0x0e0b3c20, of(X(0), V(1), 5, 1, Fills::Low), "umov w0, v1.b[5]"), (0x0e1e3c20, of(X(0), V(1), 14, 2, Fills::Low), "umov w0, v1.h[7]"),
            (0x0e143c20, of(X(0), V(1), 8, 4, Fills::Low), "umov w0, v1.s[2]"), (0x4e183c20, of(X(0), V(1), 8, 8, Fills::Low), "umov x0, v1.d[1]"),
            (0x9eae0020, of(X(0), V(1), 8, 8, Fills::Low), "fmov x0, v1.d[1]"),
            (0x0e0b2c20, of(X(0), V(1), 5, 1, Fills::Signed(4)), "smov w0, v1.b[5]"), (0x0e1e2c20, of(X(0), V(1), 14, 2, Fills::Signed(4)), "smov w0, v1.h[7]"),
            (0x4e0b2c20, of(X(0), V(1), 5, 1, Fills::Signed(8)), "smov x0, v1.b[5]"), (0x4e1e2c20, of(X(0), V(1), 14, 2, Fills::Signed(8)), "smov x0, v1.h[7]"),
            (0x4e142c20, of(X(0), V(1), 8, 4, Fills::Signed(8)), "smov x0, v1.s[2]"),
            (0x0e010d00, of(V(0), X(8), 0, 1, Fills::Every(8)), "dup v0.8b, w8"), (0x4e010d00, of(V(0), X(8), 0, 1, Fills::Every(16)), "dup v0.16b, w8"),
            (0x0e020d00, of(V(0), X(8), 0, 2, Fills::Every(8)), "dup v0.4h, w8"), (0x4e020d00, of(V(0), X(8), 0, 2, Fills::Every(16)), "dup v0.8h, w8"),
            (0x0e040d00, of(V(0), X(8), 0, 4, Fills::Every(8)), "dup v0.2s, w8"), (0x4e040d00, of(V(0), X(8), 0, 4, Fills::Every(16)), "dup v0.4s, w8"),
            (0x4e080d00, of(V(0), X(8), 0, 8, Fills::Every(16)), "dup v0.2d, x8"),
            (0x0e0b0420, of(V(0), V(1), 5, 1, Fills::Every(8)), "dup v0.8b, v1.b[5]"), (0x4e0b0420, of(V(0), V(1), 5, 1, Fills::Every(16)), "dup v0.16b, v1.b[5]"),
            (0x0e1e0420, of(V(0), V(1), 14, 2, Fills::Every(8)), "dup v0.4h, v1.h[7]"), (0x4e1e0420, of(V(0), V(1), 14, 2, Fills::Every(16)), "dup v0.8h, v1.h[7]"),
            (0x0e140420, of(V(0), V(1), 8, 4, Fills::Every(8)), "dup v0.2s, v1.s[2]"), (0x4e140420, of(V(0), V(1), 8, 4, Fills::Every(16)), "dup v0.4s, v1.s[2]"),
            (0x4e180420, of(V(0), V(1), 8, 8, Fills::Every(16)), "dup v0.2d, v1.d[1]"),
            (0x5e0b0420, of(V(0), V(1), 5, 1, Fills::Low), "mov b0, v1.b[5]"), (0x5e1e0420, of(V(0), V(1), 14, 2, Fills::Low), "mov h0, v1.h[7]"),
            (0x5e140420, of(V(0), V(1), 8, 4, Fills::Low), "mov s0, v1.s[2]"), (0x5e180420, of(V(0), V(1), 8, 8, Fills::Low), "mov d0, v1.d[1]"),
        ] {
            assert_eq!(lane_move(w), want, "{asm}");
            assert_eq!(decode(w), Insn::Other, "{asm}");
        }
        for (w, asm) in [
            (0x4e020020u32, "tbl v0.16b, {v1.16b}, v2.16b"), (0x6e024020, "ext v0.16b, v1.16b, v2.16b, #8"), (0x4ec23820, "zip1 v0.2d, v1.2d, v2.2d"),
            (0x4e421820, "uzp1 v0.8h, v1.8h, v2.8h"), (0x2f08a420, "ushll v0.8h, v1.8b, #0"), (0x4ea28420, "add v0.4s, v1.4s, v2.4s"), (0x4eb1b820, "addv s0, v1.4s"),
            (0x9e660020, "fmov x0, d1"), (0x9e670020, "fmov d0, x1"), (0x6f00e400, "movi v0.2d, #0"), (0x91000400, "add x0, x0, #1"),
            // and what no lane size is, or none that the instruction has
            (0x4e001d00, "ins with no lane size"), (0x4e101d00, "ins of 16 bytes"), (0x0e080d00, "dup v0.1d, x8"), (0x0e180420, "dup v0.1d, v1.d[1]"), (0x0e183c20, "umov w0, v1.d[1]"),
            (0x4e143c20, "umov x0, v1.s[2]"), (0x0e142c20, "smov w0, v1.s[2]"), (0x4e182c20, "smov x0, v1.d[1]"),
        ] { assert_eq!(lane_move(w), None, "{asm}"); }
    }

    #[test]
    fn loads_and_stores_of_structures() {
        // Each word beside the assembly that clang produced it from.
        let of = |load, regs, lane, bytes| Some(Structures { load, regs, lane, bytes });
        for (w, want, asm) in [
            (0x0d009040u32, of(false, 1, Some((4, 4)), 4), "st1 {v0.s}[1], [x2]"), (0x4d000c40, of(false, 1, Some((11, 1)), 1), "st1 {v0.b}[11], [x2]"),
            (0x4d9f5040, of(false, 1, Some((12, 2)), 2), "st1 {v0.h}[6], [x2], #2"), (0x4d838440, of(false, 1, Some((8, 8)), 8), "st1 {v0.d}[1], [x2], x3"),
            (0x4d209040, of(false, 2, Some((12, 4)), 8), "st2 {v0.s, v1.s}[3], [x2]"), (0x4d006840, of(false, 3, Some((10, 2)), 6), "st3 {v0.h, v1.h, v2.h}[5], [x2]"),
            (0x4d203c40, of(false, 4, Some((15, 1)), 4), "st4 {v0.b, v1.b, v2.b, v3.b}[15], [x2]"),
            (0x0dbfa440, of(false, 4, Some((0, 8)), 32), "st4 {v0.d, v1.d, v2.d, v3.d}[0], [x2], #32"),
            (0x0c007040, of(false, 1, None, 8), "st1 {v0.8b}, [x2]"), (0x4c007040, of(false, 1, None, 16), "st1 {v0.16b}, [x2]"),
            (0x4c9fa840, of(false, 2, None, 32), "st1 {v0.4s, v1.4s}, [x2], #32"), (0x0c006040, of(false, 3, None, 24), "st1 {v0.8b, v1.8b, v2.8b}, [x2]"),
            (0x4c832c40, of(false, 4, None, 64), "st1 {v0.2d, v1.2d, v2.2d, v3.2d}, [x2], x3"), (0x4c008440, of(false, 2, None, 32), "st2 {v0.8h, v1.8h}, [x2]"),
            (0x0c004840, of(false, 3, None, 24), "st3 {v0.2s, v1.2s, v2.2s}, [x2]"), (0x4c000040, of(false, 4, None, 64), "st4 {v0.16b, v1.16b, v2.16b, v3.16b}, [x2]"),
            (0x0d409040, of(true, 1, Some((4, 4)), 4), "ld1 {v0.s}[1], [x2]"), (0x4ddf845f, of(true, 1, Some((8, 8)), 8), "ld1 {v31.d}[1], [x2], #8"),
            (0x0d60105f, of(true, 2, Some((4, 1)), 2), "ld2 {v31.b, v0.b}[4], [x2]"), (0x4d40c840, of(true, 1, None, 4), "ld1r {v0.4s}, [x2]"),
            (0x0d60c040, of(true, 2, None, 2), "ld2r {v0.8b, v1.8b}, [x2]"), (0x4d40e440, of(true, 3, None, 6), "ld3r {v0.8h, v1.8h, v2.8h}, [x2]"),
            (0x4d60ec40, of(true, 4, None, 32), "ld4r {v0.2d, v1.2d, v2.2d, v3.2d}, [x2]"), (0x0c407040, of(true, 1, None, 8), "ld1 {v0.8b}, [x2]"),
            (0x4c40a040, of(true, 2, None, 32), "ld1 {v0.16b, v1.16b}, [x2]"), (0x4c400840, of(true, 4, None, 64), "ld4 {v0.4s, v1.4s, v2.4s, v3.4s}, [x2]"),
            (0xad000020, None, "stp q0, q0, [x1]"), (0x3c810440, None, "str q0, [x2], #16"), (0xc89ffc40, None, "stlr x0, [x2]"), (0x4e212820, None, "xtn2 v0.16b, v1.8h"),
        ] {
            assert_eq!(structures(w), want, "{asm}");
            if want.is_some() { assert_eq!(decode(w), Insn::Other, "{asm}"); }
        }
    }

    #[test]
    fn everything_else_is_other() {
        assert_eq!(decode(0x91000400), Insn::Other); // add x0, x0, #1
        assert_eq!(decode(0xd503201f), Insn::Other); // nop
        assert_eq!(decode(0xd65f03c0), Insn::Other); // ret
    }

    #[test]
    fn addresses() {
        let x = xs(); // x[n] = 0x1000 * (n + 1); x[31] (sp) = 0x20000
        assert_eq!(effective_address(&decode(0xf9400d00), &x), Some(0x9000 + 24)); // ldr x0, [x8, #24]
        assert_eq!(effective_address(&decode(0xb85fc3a9), &x), Some(0x1e000 - 4)); // ldur w9, [x29, #-4]
        assert_eq!(effective_address(&decode(0xf8637841), &x), Some(0x3000 + (0x4000 << 3))); // ldr x1, [x2, x3, lsl #3]
        assert_eq!(effective_address(&decode(0xa8c17bfd), &x), Some(0x20000)); // ldp x29, x30, [sp], #16: the base before
        assert_eq!(effective_address(&decode(0xa9bf7bfd), &x), Some(0x20000 - 16)); // stp x29, x30, [sp, #-16]!
        assert_eq!(effective_address(&decode(0xf90007e0), &x), Some(0x20000 + 8)); // str x0, [sp, #8]
        assert_eq!(effective_address(&decode(0xf81f03a8), &x), Some(0x1e000 - 16)); // stur x8, [x29, #-16]
        assert_eq!(effective_address(&decode(0x3cc10441), &x), Some(0x3000)); // ldr q1, [x2], #16
        assert_eq!(effective_address(&decode(0xac7f0c22), &x), Some(0x2000 - 32)); // ldnp q2, q3, [x1, #-32]
        assert_eq!(effective_address(&decode(0xaa0903e0), &x), None);
        let mut y = x;
        y[3] = 0xffff_ffff_0000_0002;
        assert_eq!(effective_address(&decode(0xf8635841), &y), Some(0x3000 + (2 << 3))); // ldr x1, [x2, w3, uxtw #3]
    }
}
