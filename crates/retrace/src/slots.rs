//! Where a function keeps its variables, as `dwarfdump --show-children` prints the function's entry: for the line of a cut in code that isn't optimised (rulings T5-df to T5-dn).
//!
//! rustc 1.95 writes no entry for some `let`s that it stores (`let y = x + 1000; y as u8` has only `x`), so a slot that isn't listed can still be a variable's.

/// Those of one function, of its own and of all that was put into it, that have a slot. A variable whose place is a location list or a register is none of them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Slots {
    pub slots: Vec<Slot>,
}

/// One variable or parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// From the frame pointer, where not from the stack pointer.
    pub from_fp: bool,
    pub at: i64,
    /// Of an integer or a `bool`. `None` for every other type, whose size isn't asked for.
    pub bytes: Option<u64>,
    /// Whether its type is one whole integer: of Rust's, or of C's through its typedefs. Not a `bool`, a `char`, a float, a pointer or anything with parts.
    pub integer: bool,
    pub parameter: bool,
    /// The call that put the function which has it into this one, the innermost. `Some(None)` where its file or line can't be read, or the line is 0: it is that call's all the same.
    pub call: Option<Option<(String, u32)>>,
    /// The addresses of the innermost block or call that it is in; none where it is the function's own, in no block.
    pub scope: Vec<(u64, u64)>,
    /// The blocks and calls that it is in, the outermost first, each by a number of its own.
    pub chain: Vec<usize>,
}

impl Slots {
    /// The one variable at a place, of those that `there` picks. Where all of them say the same, that; else, of those whose scope holds `pc`, the one whose scope is outside all the others':
    /// who has the place outermost stored it first, and the inner ones got it without a store. `None` where there is none, `Some(None)` where it isn't known which is meant: two calls side
    /// by side, or two that differ in size or in being a number. The scope decides only among those that differ: what stores an argument into the parameter of a function that was put
    /// there stands before that call's first address.
    pub fn one(&self, pc: u64, there: impl Fn(&Slot) -> bool) -> Option<Option<&Slot>> {
        let same = |a: &Slot, b: &Slot| (a.bytes, a.integer, a.parameter, &a.call) == (b.bytes, b.integer, b.parameter, &b.call);
        let all: Vec<&Slot> = self.slots.iter().filter(|slot| there(slot)).collect();
        let first = *all.first()?;
        if all.iter().all(|slot| same(slot, first)) { return Some(Some(first)); }
        let held: Vec<&Slot> = all.into_iter().filter(|slot| slot.scope.is_empty() || slot.scope.iter().any(|&(low, high)| (low..high).contains(&pc))).collect();
        let Some(&outer) = held.iter().min_by_key(|slot| slot.chain.len()) else { return Some(None) };
        let sure = held.iter().all(|slot| slot.chain.starts_with(&outer.chain) && (slot.bytes, slot.integer) == (outer.bytes, outer.integer) && (slot.chain != outer.chain || same(slot, outer)));
        Some(sure.then_some(outer))
    }
}

/// The number of the function's entry in what `dwarfdump --lookup` printed for an address in it. It stands before the tag.
pub fn subprogram_at(text: &str) -> Option<String> {
    let tag = text.rfind("DW_TAG_subprogram")?;
    Some(text[..tag].rsplit('\n').next()?.split(':').next()?.trim().to_string())
}

/// The slots in what `dwarfdump --show-children` printed of a function's entry. `entry_at` answers with what it prints of another entry, by its number: what was put into a function
/// has its type only in the entry that it is a copy of, and a typedef of the program's says what it is in its own.
pub fn read(text: &str, mut entry_at: impl FnMut(&str) -> Option<String>) -> Slots {
    // Only these two frame bases are understood: with another one, no `DW_OP_fbreg` has a slot.
    let frame_is_fp = match value(text, "DW_AT_frame_base") { Some("DW_OP_reg29 W29)") => Some(true), Some("DW_OP_reg31 WSP)") => Some(false), _ => None };
    let mut found = Slots::default();
    // The blocks and calls that the entry being read is in, each with how far in it stands, its number here, its addresses, and for a call where it is.
    #[allow(clippy::type_complexity)]
    let mut inside: Vec<(usize, usize, Vec<(u64, u64)>, Option<Option<(String, u32)>>)> = Vec::new();
    let mut scopes = 0;
    for chunk in text.split("\n0x") {
        let Some((head, entry)) = chunk.split_once("DW_TAG_") else { continue };
        let Some(indent) = head.split_once(':').map(|(_, space)| space.len()) else { continue };
        inside.retain(|&(at, ..)| at < indent);
        if entry.starts_with("inlined_subroutine") {
            let file = value(entry, "DW_AT_call_file").and_then(|v| v.split('"').nth(1));
            let line = value(entry, "DW_AT_call_line").and_then(|v| v.split(')').next()?.parse().ok()).filter(|&line| line != 0);
            scopes += 1;
            inside.push((indent, scopes, addresses(entry), Some(file.map(str::to_string).zip(line))));
            continue;
        }
        if entry.starts_with("lexical_block") {
            scopes += 1;
            inside.push((indent, scopes, addresses(entry), None));
            continue;
        }
        let parameter = entry.starts_with("formal_parameter");
        if !parameter && !entry.starts_with("variable") { continue; }
        let Some((from_fp, at)) = value(entry, "DW_AT_location").and_then(|v| place(v, frame_is_fp)) else { continue };
        let ty = type_of(entry).or_else(|| type_of(&entry_at(value(entry, "DW_AT_abstract_origin")?.split([' ', ')']).next()?)?));
        let (bytes, integer) = ty.map_or((None, false), |ty| of_type(ty, &mut entry_at));
        found.slots.push(Slot { from_fp, at, bytes, integer, parameter, call: inside.iter().rev().find_map(|(_, _, _, call)| call.clone()),
            scope: inside.iter().rev().find(|(_, _, scope, _)| !scope.is_empty()).map(|(_, _, scope, _)| scope.clone()).unwrap_or_default(), chain: inside.iter().map(|&(_, scope, ..)| scope).collect() });
    }
    found
}

/// The number of the type's entry in what `dwarfdump` printed of one entry.
fn type_of(entry: &str) -> Option<String> { Some(value(entry, "DW_AT_type")?.split_once(" \"")?.0.to_string()) }

/// How many typedefs, `const`s and `volatile`s are followed to the type under them.
const TYPEDEFS_MAX: usize = 8;

/// The bytes of a type, and whether it is one whole integer. The type's own entry says it, and no name does: a C program's `bool` can have 4 bytes, and its `u32` can be a struct.
fn of_type(mut at: String, entry_at: &mut impl FnMut(&str) -> Option<String>) -> (Option<u64>, bool) {
    for _ in 0..TYPEDEFS_MAX {
        let Some(entry) = entry_at(&at) else { break };
        let tag = entry.split_once("DW_TAG_").map_or("", |(_, rest)| rest);
        if tag.starts_with("base_type") {
            let bytes = value(&entry, "DW_AT_byte_size").and_then(|v| u64::from_str_radix(v.strip_suffix(')')?.strip_prefix("0x")?, 16).ok());
            // C's `char` is a letter, whatever its sign.
            let integer = matches!(value(&entry, "DW_AT_encoding"), Some("DW_ATE_signed)" | "DW_ATE_unsigned)" | "DW_ATE_signed_char)" | "DW_ATE_unsigned_char)"))
                && value(&entry, "DW_AT_name") != Some("\"char\")");
            return (bytes, integer);
        }
        if !["typedef", "const_type", "volatile_type"].iter().any(|of| tag.starts_with(of)) { break; }
        let Some(under) = type_of(&entry) else { break };
        at = under;
    }
    (None, false)
}

/// The addresses of an entry: the ranges of `DW_AT_ranges`, `[0x.., 0x..)` each, else from `DW_AT_low_pc` to `DW_AT_high_pc`.
pub(crate) fn addresses(entry: &str) -> Vec<(u64, u64)> {
    let hex = |v: &str| u64::from_str_radix(v.trim().split(')').next()?.strip_prefix("0x")?, 16).ok();
    if let Some((_, ranges)) = entry.split_once("DW_AT_ranges") {
        return ranges.split('[').skip(1).filter_map(|range| { let (low, rest) = range.split_once(',')?; Some((hex(low)?, hex(rest)?)) }).collect();
    }
    value(entry, "DW_AT_low_pc").and_then(hex).zip(value(entry, "DW_AT_high_pc").and_then(hex)).into_iter().collect()
}

/// What stands after `name` and its parenthesis.
fn value<'a>(entry: &'a str, name: &str) -> Option<&'a str> { entry.lines().find_map(|l| l.trim_start().strip_prefix(name)?.strip_prefix("\t(")) }

/// Whether from the frame pointer, and how far: `DW_OP_fbreg -12)`, `DW_OP_breg31 WSP+24)`. `None` for a register and a location list.
fn place(at: &str, frame_is_fp: Option<bool>) -> Option<(bool, i64)> {
    let at = at.strip_suffix(')')?;
    let number = |v: &str| v.trim_start_matches('+').parse::<i64>().ok();
    if let Some(off) = at.strip_prefix("DW_OP_fbreg ") { return Some((frame_is_fp?, number(off)?)); }
    if let Some(off) = at.strip_prefix("DW_OP_breg31 WSP") { return Some((false, number(off)?)); }
    at.strip_prefix("DW_OP_breg29 W29").and_then(number).map(|off| (true, off))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(from_fp: bool, at: i64, bytes: Option<u64>, parameter: bool, call: Option<u32>) -> Slot { Slot { from_fp, at, bytes, integer: bytes.is_some(), parameter, call: call.map(|line| Some(("/w/tail.rs".to_string(), line))), scope: vec![], chain: vec![] } }

    /// Without the scope and the chain, which the cases below are for.
    fn bare(slots: &[Slot]) -> Vec<Slot> { slots.iter().map(|slot| Slot { scope: vec![], chain: vec![], ..slot.clone() }).collect() }

    /// What `dwarfdump` prints of the entry of an integer's type, of a `bool`'s and of every other's.
    fn base(name: &str, encoding: &str, bytes: u64) -> String { format!("0x00000001: DW_TAG_base_type\n              DW_AT_name\t(\"{name}\")\n              DW_AT_encoding\t({encoding})\n              DW_AT_byte_size\t({bytes:#04x})\n") }

    /// rustc 1.95.0 and 1.100.0 print the same but for the numbers of the entries: a function with a parameter, a variable in a block, and two calls put into one another.
    #[test]
    fn the_slots_of_a_function_of_rustc_s_with_two_calls_put_into_one_another() {
        for (ty, rec) in [("0x00002554", "0x0000472d"), ("0x0000280c", "0x00004680")] {
            let text = format!("0x00003118: DW_TAG_subprogram\n              DW_AT_frame_base\t(DW_OP_reg29 W29)\n              DW_AT_name\t(\"helper1\")\n\n\
0x00003131:   DW_TAG_formal_parameter\n                DW_AT_location\t(DW_OP_breg31 WSP+24)\n                DW_AT_type\t({rec} \"tail::Rec *\")\n\n\
0x0000313f:   DW_TAG_formal_parameter\n                DW_AT_location\t(DW_OP_fbreg -12)\n                DW_AT_type\t({ty} \"u32\")\n\n\
0x0000314d:   DW_TAG_lexical_block\n                DW_AT_low_pc\t(0x0000000100002820)\n\n\
0x0000315a:     DW_TAG_variable\n                  DW_AT_location\t(DW_OP_fbreg -8)\n                  DW_AT_type\t({ty} \"u32\")\n\n\
0x00003169:     DW_TAG_inlined_subroutine\n                  DW_AT_call_file\t(\"/w/tail.rs\")\n                  DW_AT_call_line\t(134)\n\n\
0x0000317d:       DW_TAG_formal_parameter\n                    DW_AT_location\t(DW_OP_fbreg -2)\n                    DW_AT_abstract_origin\t(0x0000310c \"c\")\n\n\
0x00003185:       DW_TAG_inlined_subroutine\n                    DW_AT_call_file\t(\"/w/tail.rs\")\n                    DW_AT_call_line\t(120)\n\n\
0x00003199:         DW_TAG_formal_parameter\n                      DW_AT_location\t(DW_OP_fbreg -1)\n                      DW_AT_abstract_origin\t(0x00001da6 \"small\")\n\n\
0x000031a1:         NULL\n");
            let mut asked = Vec::new();
            let found = read(&text, |at| { asked.push(at.to_string()); Some(match at {
                "0x0000310c" | "0x00001da6" => "              DW_AT_type\t(0x00000088 \"u8\")\n".to_string(),
                "0x00000088" => base("u8", "DW_ATE_unsigned", 1),
                _ if at == ty => base("u32", "DW_ATE_unsigned", 4),
                _ => "0x00000002: DW_TAG_pointer_type\n".to_string(),
            }) });
            assert_eq!(bare(&found.slots), [slot(false, 24, None, true, None), slot(true, -12, Some(4), true, None), slot(true, -8, Some(4), false, None),
                                     slot(true, -2, Some(1), true, Some(134)), slot(true, -1, Some(1), true, Some(120))]);
            // The pointer is asked about too, and its entry here isn't one that names another type.
            assert_eq!(asked, [rec, ty, ty, "0x0000310c", "0x00000088", "0x00001da6", "0x00000088"]);
        }
    }

    /// Apple clang, a leaf function: the frame base is the stack pointer. A variable in a register or in a location list has no slot.
    #[test]
    fn the_slots_of_a_function_of_clang_s_and_those_that_have_none() {
        let text = "0x00067b07: DW_TAG_subprogram\n              DW_AT_frame_base\t(DW_OP_reg31 WSP)\n              DW_AT_type\t(0x00067b76 \"uint8_t\")\n\n\
0x00067b17:   DW_TAG_formal_parameter\n                DW_AT_location\t(DW_OP_fbreg +12)\n                DW_AT_type\t(0x00067b92 \"uint32_t\")\n\n\
0x00067b23:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +8)\n                DW_AT_type\t(0x00067b92 \"uint32_t\")\n\n\
0x00067b2f:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_reg0 W0)\n                DW_AT_type\t(0x00067b92 \"uint32_t\")\n\n\
0x00067b3b:   DW_TAG_variable\n                DW_AT_location\t(0x00000000: \n                   [0x100000000, 0x100000004): DW_OP_reg0 W0)\n                DW_AT_type\t(0x00067b92 \"uint32_t\")\n\n\
0x00067b47:   NULL\n";
        assert_eq!(bare(&read(text, |_| Some(base("uint32_t", "DW_ATE_unsigned", 4))).slots), [slot(false, 12, Some(4), true, None), slot(false, 8, Some(4), false, None)]);
    }

    /// rustc leaves several variables at one place in the generic functions of core that it compiles into a program: those of the blocks that hold the address count, and two of different
    /// sizes there are not known. A call whose line is 0 is a call still.
    #[test]
    fn one_place_has_the_variable_of_the_scope_that_holds_the_address() {
        let entry = |at: &str, tag: &str, rest: &str| format!("\n{at}: {}DW_TAG_{}\n{rest}", &tag[..tag.len() - tag.trim_start().len()], tag.trim_start());
        let range = |low: u64, high: u64| format!("                DW_AT_low_pc\t({low:#x})\n                DW_AT_high_pc\t({high:#x})\n");
        let var = |ty: &str| format!("                DW_AT_location\t(DW_OP_fbreg -8)\n                DW_AT_type\t(0x00000088 \"{ty}\")\n");
        let text = format!("0x00000100: DW_TAG_subprogram\n              DW_AT_frame_base\t(DW_OP_reg29 W29)\n{}{}{}{}{}{}",
            entry("0x00000110", "  variable", &var("u32")),
            entry("0x00000120", "  lexical_block", &range(0x10, 0x20)), entry("0x00000130", "    variable", &var("u8")),
            entry("0x00000140", "  inlined_subroutine", &format!("{}                DW_AT_call_file\t(\"/w/a.rs\")\n                DW_AT_call_line\t(0)\n", range(0x30, 0x40))),
            entry("0x00000150", "    formal_parameter", &var("u8")), entry("0x00000160", "    formal_parameter", &var("u16")));
        let mut types = [("u32", 4), ("u8", 1), ("u8", 1), ("u16", 2)].into_iter();
        let found = read(&text, |_| types.next().map(|(name, bytes)| base(name, "DW_ATE_unsigned", bytes)));
        let at = |pc| found.one(pc, |slot| slot.at == -8).map(|one| one.map(|slot| (slot.bytes, slot.call.clone())));
        assert_eq!([at(0x8), at(0x18), at(0x38)], [Some(Some((Some(4), None))), Some(None), Some(None)]);
        assert_eq!(found.slots[2].call, Some(None));
    }

    /// Of two calls one inside the other the outer one has the place; of two side by side the address says which, and where it holds neither it isn't known. C++'s `auto [a, b] = pair`
    /// leaves no entry for the pair and one of 2 bytes for `a` at its place: the width says that a store of 4 there is not `a`'s.
    #[test]
    fn the_outer_of_two_calls_has_the_place() {
        let call = |at: &str, pad: &str, low: u64, high: u64, line: u32| format!("\n{at}: {pad}DW_TAG_inlined_subroutine\n                DW_AT_low_pc\t({low:#x})\n                DW_AT_high_pc\t({high:#x})\n                DW_AT_call_file\t(\"/w/a.rs\")\n                DW_AT_call_line\t({line})\n");
        let var = |at: &str, pad: &str, off: i64| format!("\n{at}: {pad}DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg {off})\n                DW_AT_type\t(0x00000088 \"u16\")\n");
        let text = format!("0x00000100: DW_TAG_subprogram\n              DW_AT_frame_base\t(DW_OP_reg29 W29)\n{}{}{}{}{}{}{}",
            call("0x00000110", "  ", 0x10, 0x40, 45), var("0x00000120", "    ", -28), call("0x00000130", "    ", 0x20, 0x30, 911), var("0x00000140", "      ", -28),
            call("0x00000150", "  ", 0x50, 0x60, 7), var("0x00000160", "    ", -28), var("0x00000170", "  ", -40));
        let found = read(&text, |_| Some(base("u16", "DW_ATE_unsigned", 2)));
        let line = |pc| found.one(pc, |slot| slot.at == -28).map(|one| one.and_then(|slot| slot.call.clone().flatten()).map(|(_, line)| line));
        assert_eq!([line(0x28), line(0x58), line(0x80)], [Some(Some(45)), Some(Some(7)), Some(None)]);
        assert_eq!(found.one(0x80, |slot| slot.at == -40).map(|one| one.and_then(|slot| slot.bytes)), Some(Some(2)));
    }

    /// A typedef of a C program's own is an integer by what it is of, and `bool` and a struct are none.
    #[test]
    fn a_typedef_is_followed_to_its_integer() {
        let text = "0x00000100: DW_TAG_subprogram\n              DW_AT_frame_base\t(DW_OP_reg31 WSP)\n\n\
0x00000110:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +8)\n                DW_AT_type\t(0x00000200 \"len_t\")\n\n\
0x00000120:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +7)\n                DW_AT_type\t(0x00000300 \"_Bool\")\n\n\
0x00000130:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +0)\n                DW_AT_type\t(0x00000400 \"u32\")\n\n\
0x00000140:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +16)\n                DW_AT_type\t(0x00000500 \"bool\")\n\n\
0x00000150:   DW_TAG_variable\n                DW_AT_location\t(DW_OP_fbreg +20)\n                DW_AT_type\t(0x00000600 \"char\")\n";
        // The names are a C program's own: its `bool` has 4 bytes, and its `u32` is a struct.
        let typedef = |of: &str| format!("0x00000001: DW_TAG_typedef\n              DW_AT_type\t({of} \"under\")\n");
        let found = read(text, |at| Some(match at {
            "0x00000200" => typedef("0x00000210"),
            "0x00000210" => base("unsigned int", "DW_ATE_unsigned", 4),
            "0x00000300" => base("_Bool", "DW_ATE_boolean", 1),
            "0x00000400" => "0x00000400: DW_TAG_structure_type\n              DW_AT_name\t(\"u32\")\n              DW_AT_byte_size\t(0x04)\n".to_string(),
            "0x00000500" => typedef("0x00000210"),
            _ => base("char", "DW_ATE_signed_char", 1),
        }));
        assert_eq!(found.slots.iter().map(|slot| (slot.bytes, slot.integer)).collect::<Vec<_>>(), [(Some(4), true), (Some(1), false), (None, false), (Some(4), true), (Some(1), false)]);
    }

    #[test]
    fn the_number_of_a_function_s_entry_stands_before_its_tag() {
        let text = "0x0000000b: DW_TAG_compile_unit\n\n0x00003118:   DW_TAG_subprogram\n                DW_AT_name\t(\"helper1\")\n";
        assert_eq!(subprogram_at(text).as_deref(), Some("0x00003118"));
    }
}
