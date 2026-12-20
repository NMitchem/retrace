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
    /// `rd` receives all of `rm`'s value.
    Mov { rd: Reg, rm: Reg },
    Other,
}

fn sext(v: u32, bits: u32) -> i64 { (i64::from(v) << (64 - bits)) >> (64 - bits) }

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
    // ORR Rd, ZR, Rm (the 64-bit and 32-bit forms), shift 0.
    if w & 0xffe0_ffe0 == 0xaa00_03e0 || w & 0xffe0_ffe0 == 0x2a00_03e0 {
        return (rd != 31 && rm != 31).then_some(Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rm) });
    }
    // ADD Rd, Rn, #0 (a move to or from SP).
    if w & 0xffc0_0000 == 0x9100_0000 && (w >> 10) & 0xfff == 0 {
        return Some(Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rn) });
    }
    // FMOV Dd, Dn and FMOV Sd, Sn.
    if w & 0xffff_fc00 == 0x1e60_4000 || w & 0xffff_fc00 == 0x1e20_4000 {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::V(rn) });
    }
    // MOV Vd.16B, Vn.16B and the 8B form (ORR with both sources the same).
    if (w & 0xbfe0_fc00 == 0x0ea0_1c00) && rm == rn {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::V(rn) });
    }
    // FMOV between a general and a SIMD&FP register, both sizes.
    if w & 0xffff_fc00 == 0x9e66_0000 || w & 0xffff_fc00 == 0x1e26_0000 {
        return Some(Insn::Mov { rd: Reg::X(rd), rm: Reg::V(rn) });
    }
    if w & 0xffff_fc00 == 0x9e67_0000 || w & 0xffff_fc00 == 0x1e27_0000 {
        return Some(Insn::Mov { rd: Reg::V(rd), rm: Reg::X(rn) });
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
        assert_eq!(decode(0xaa0903e0), Insn::Mov { rd: X(0), rm: X(9) }); // mov x0, x9
        assert_eq!(decode(0x2a0903e0), Insn::Mov { rd: X(0), rm: X(9) }); // mov w0, w9
        assert_eq!(decode(0x910003fd), Insn::Mov { rd: X(29), rm: X(31) }); // mov x29, sp
        assert_eq!(decode(0x1e604020), Insn::Mov { rd: V(0), rm: V(1) }); // fmov d0, d1
        assert_eq!(decode(0x1e204020), Insn::Mov { rd: V(0), rm: V(1) }); // fmov s0, s1
        assert_eq!(decode(0x4ea11c20), Insn::Mov { rd: V(0), rm: V(1) }); // mov v0.16b, v1.16b
        assert_eq!(decode(0x9e660020), Insn::Mov { rd: X(0), rm: V(1) }); // fmov x0, d1
        assert_eq!(decode(0x9e670020), Insn::Mov { rd: V(0), rm: X(1) }); // fmov d0, x1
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
