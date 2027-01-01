//! M58 B3: file and line for a pc in the program's own code, through macOS's `atos`. The image is trusted only when
//! `image::resolve_image` found one whose `LC_UUID` is the recorded one.
//!
//! M58 final review: `atos` reads a dSYM, never the image itself. Cargo dev builds of one source in two directories
//! get the same `LC_UUID` (the linker leaves the debug map out of its hash), and `atos` given a binary that relies on
//! a debug map answers from macOS's UUID-keyed symbol cache: it printed the path, and after an edit that kept the
//! UUID the line, of whichever copy had been looked up first (`source_e2e`), and the UUID check cannot see that. So
//! each epoch's map makes its own dSYM once, with `dsymutil <image> -o <private temp dir>/<name>.dSYM`, which reads
//! that image's own debug map, and removes it on drop. A dSYM already beside the image (`<image>.dSYM`, which
//! `clang -g` writes when it compiles and links in one step, after deleting the objects the debug map names) is read
//! in place when its `LC_UUID` is the recorded one. `atos` is given the slice's `-arch`.
//!
//! This is the one host-derived field of `debug`'s output (it comes from the host's file and tools, not from
//! the recording), and it is never written into a trace. Every failure degrades to "no file, no line" plus one
//! note saying why; nothing here can fail a command, and every tool run is bounded (`tool.rs`).
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use retrace_core::EXE_BASE;
use crate::tool::{self, ToolError};

/// How long one `dwarfdump --lookup` may take, in seconds. It is a hundredth of one on a dSYM of 55 MB.
const DWARFDUMP_SECS: u64 = 30;

/// The executable of one epoch, as far as lines are concerned.
pub struct SourceMap {
    /// The trusted image, or the reason there is none (`resolve_image`'s own line, or empty for no candidate).
    image: Result<PathBuf, String>,
    /// The recorded `LC_UUID`, which the dSYM read must carry too. `None` only for an image with none (T0-5's
    /// fallback).
    want: Option<[u8; 16]>,
    /// The end of the executable's `__TEXT` in the guest: a pc in `EXE_BASE..text_end` is the program's own.
    text_end: u64,
    /// The dSYM `atos` reads, made at the first lookup that needs one, or the note saying why there is none.
    dsym: OnceCell<Result<Dsym, String>>,
    /// `optimised`'s answers.
    optimised: RefCell<HashMap<u64, Option<bool>>>,
    /// `wraps_in`'s answers.
    wraps: RefCell<HashMap<u64, Option<(u32, bool)>>>,
    /// `returns`, by pc.
    returned: RefCell<HashMap<u64, Returned>>,
    /// Those of them that are in C (`is_c`).
    in_c: RefCell<HashSet<u64>>,
    long: RefCell<HashMap<(u64, u32), bool>>,
    /// `bits_returned`, by pc.
    bits: RefCell<HashMap<u64, Option<u32>>>,
    /// The number of the entry of the function that has an instruction, by its address.
    entries: RefCell<HashMap<u64, Option<String>>>,
    /// `begins_on`, by pc, and `returns_of`, by the number of the function's entry.
    begun: RefCell<HashMap<u64, Option<u32>>>,
    rets: RefCell<HashMap<String, Vec<u64>>>,
    /// `slots`, by the number of the function's entry.
    slotted: RefCell<HashMap<String, std::rc::Rc<crate::slots::Slots>>>,
}

/// A dSYM for one image: where it is, the `-arch` of the slice, and the private directory to remove on drop when
/// this map made it.
struct Dsym {
    bundle: PathBuf,
    arch: &'static str,
    /// Held for its `Drop`.
    _scratch: Option<Scratch>,
    /// What `atos` said of each pc.
    located: RefCell<HashMap<u64, Located>>,
}

/// What `atos -i` says of a pc.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Located {
    /// The file and line in the function whose symbol holds the instruction: where code was put into it, the line of that call.
    pub line: Option<(String, u32)>,
    /// M70: where a function of the program's own was put into that one and holds the instruction, the innermost such.
    pub inlined: Option<Inlined>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inlined { pub function: String, pub file: String, pub line: u32 }

/// A private temp directory (`retrace-dsym-<pid>-<n>` under `std::env::temp_dir()`), removed with everything in it
/// on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

impl Scratch {
    fn new() -> Result<Scratch, String> {
        use std::os::unix::fs::DirBuilderExt;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let mut last = String::new();
        for _ in 0..16 {
            let p = base.join(format!("retrace-dsym-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match std::fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(Scratch(p)),
                Err(e) => last = e.to_string(),
            }
        }
        Err(format!("dsymutil failed: no private directory under {}: {last}", base.display()))
    }
}

impl SourceMap {
    pub fn new(image: Result<String, String>, want: Option<[u8; 16]>, text_end: u64) -> SourceMap {
        SourceMap { image: image.map(PathBuf::from), want, text_end, dsym: OnceCell::new(), optimised: RefCell::default(), wraps: RefCell::default(), returned: RefCell::default(), in_c: RefCell::default(), long: RefCell::default(), bits: RefCell::default(), entries: RefCell::default(), slotted: RefCell::default(), begun: RefCell::default(), rets: RefCell::default() }
    }

    /// The dSYM, made at the first call, or the note saying why there is none.
    fn dsym(&self) -> Result<&Dsym, Option<String>> {
        let image = self.image.as_ref().map_err(|line| note_of(line))?;
        self.dsym.get_or_init(|| make_dsym(image, self.want)).as_ref().map_err(|note| Some(note.clone()))
    }

    /// M69: the types of both operands of the `assert_failed` that starts at `start`.
    pub fn operands(&self, start: u64) -> Result<crate::shape::Operands, String> {
        let dsym = self.dsym().map_err(|note| note.unwrap_or_else(|| "the program is not at the recorded path".into()))?;
        let files = std::fs::read_dir(dsym.bundle.join("Contents/Resources/DWARF")).map_err(|e| format!("the dSYM could not be read: {e}"))?;
        let mut why = "the dSYM holds no debug info".to_string();
        for file in files.flatten().filter_map(|f| std::fs::read(f.path()).ok()) {
            if self.want.is_some() && retrace_guest::file_uuid(&file) != self.want { continue; }
            let bytes = retrace_guest::try_slice_native(&file).unwrap_or(&file);
            match crate::shape::operands(bytes, start) { Ok(found) => return Ok(found), Err(e) => why = e }
        }
        Err(why)
    }

    /// Whether the compile unit that holds `pc` was built with optimisation; `None` when that is not known: a pc outside the executable or in no unit, a
    /// unit that does not tell, no dSYM, or no `dwarfdump`. Of one program some units are and some are not: the standard library in a debug build is.
    pub fn optimised(&self, pc: u64) -> Option<bool> {
        if !(EXE_BASE..self.text_end).contains(&pc) { return None; }
        if let Some(&known) = self.optimised.borrow().get(&pc) { return known; }
        let known = self.dwarfdump(&[&format!("--lookup={pc:#x}")]).as_deref().and_then(unit_is_optimised);
        self.optimised.borrow_mut().insert(pc, known);
        known
    }

    /// What `dwarfdump` prints of the dSYM.
    fn dwarfdump(&self, what: &[&str]) -> Option<String> {
        let dsym = self.dsym().ok()?;
        let mut cmd = Command::new("/usr/bin/dwarfdump");
        cmd.arg(format!("--arch={}", dsym.arch)).args(what).arg(&dsym.bundle);
        let ran = tool::run(&mut cmd, None, DWARFDUMP_SECS);
        if matches!(ran, Err(ToolError::TimedOut)) && retrace_arch::verbose() {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "retrace: {}", tool::no_answer("dwarfdump", DWARFDUMP_SECS));
        }
        let found = ran.ok().filter(|r| r.status.success())?;
        Some(String::from_utf8_lossy(&found.stdout).into_owned())
    }

    /// How many bits the type has in which the instruction at `pc` calculated, and whether it has a sign, where that is one of core's `wrapping_...` or `unchecked_...` of an integer that was put into the function that
    /// called it. Such a sum has no look for an overflow, whose width would say it. An ordinary `a + b` is no function's and has no answer here.
    pub fn wraps_in(&self, pc: u64) -> Option<(u32, bool)> {
        if !(EXE_BASE..self.text_end).contains(&pc) { return None; }
        if let Some(&known) = self.wraps.borrow().get(&pc) { return known; }
        let known = || {
            let entry = |at: &str| self.dwarfdump(&[&format!("--debug-info={at}")]);
            let of = self.dwarfdump(&[&format!("--lookup={pc:#x}")]).as_deref().and_then(put_in).and_then(entry)?;
            // A method's name and type are where it is declared.
            let declared = refers_to(&of, "DW_AT_specification").and_then(entry);
            wrapping_type(declared.as_deref().unwrap_or(&of))
        };
        let known = known();
        self.wraps.borrow_mut().insert(pc, known);
        known
    }

    /// Whether every parameter of the function that has the instruction at `pc` is an integer of `bytes`, 4 or 8, or more, a pointer or a reference. `false` where nothing says.
    pub fn takes_none_below(&self, pc: u64, bytes: u32) -> bool {
        if let Some(&known) = self.long.borrow().get(&(pc, bytes)) { return known; }
        let known = self.has_only_long_parameters(pc, bytes);
        self.long.borrow_mut().insert((pc, bytes), known);
        known
    }

    fn has_only_long_parameters(&self, pc: u64, bytes: u32) -> bool {
        if !(EXE_BASE..self.text_end).contains(&pc) { return false; }
        // Where a call was inlined there, the function is one of the parents of that.
        let Some(found) = self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")]) else { return false };
        // The number of the function's own entry stands before its tag.
        let Some(tag) = found.rfind("DW_TAG_subprogram") else { return false };
        let Some(at) = found[..tag].rsplit('\n').next().and_then(|l| l.split(':').next()) else { return false };
        let entry = |at: &str| self.dwarfdump(&["--show-children", &format!("--debug-info={at}")]);
        entry(at.trim()).is_some_and(|text| takes_only_long(&text, bytes, entry))
    }

    /// Where the function that has the instruction at `pc` keeps its variables. `None` where nothing says. Asked only when a cut in code that isn't optimised needs a line: one
    /// `dwarfdump` for the address, one for the function's entry, and one for each type that only an entry elsewhere has; all kept.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn slots(&self, pc: u64) -> Option<std::rc::Rc<crate::slots::Slots>> {
        if !(EXE_BASE..self.text_end).contains(&pc) { return None; }
        let known = self.entries.borrow().get(&pc).cloned();
        let at = known.unwrap_or_else(|| {
            // Without its parents an address in a function that was put into another one names only that one.
            let at = self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")]).as_deref().and_then(crate::slots::subprogram_at);
            self.entries.borrow_mut().insert(pc, at.clone());
            at
        })?;
        if let Some(known) = self.slotted.borrow().get(&at) { return Some(known.clone()); }
        let text = self.dwarfdump(&["--show-children", &format!("--debug-info={at}")])?;
        let mut types: HashMap<String, Option<String>> = HashMap::new();
        let found = std::rc::Rc::new(crate::slots::read(&text, |origin| types.entry(origin.to_string())
            .or_insert_with(|| self.dwarfdump(&[&format!("--debug-info={origin}")])).clone()));
        self.slotted.borrow_mut().insert(at, found.clone());
        Some(found)
    }

    /// What the function returns that has the instruction at `pc`, whatever was put into it.
    pub fn returns(&self, pc: u64) -> Returned {
        if !(EXE_BASE..self.text_end).contains(&pc) { return Returned::Widened; }
        if let Some(&known) = self.returned.borrow().get(&pc) { return known; }
        let known = match self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")]) {
            Some(text) if is_of_another_language(&text) => {
                if languages(&text).all(|l| l.contains("DW_LANG_C") || l.contains("DW_LANG_ObjC")) { self.in_c.borrow_mut().insert(pc); }
                Returned::Widened
            }
            Some(text) => function_of(&text).and_then(|of| self.returned_bits(of.to_string())).map_or(Returned::Unknown, Returned::Bits),
            None => Returned::Unknown,
        };
        self.returned.borrow_mut().insert(pc, known);
        known
    }

    /// Whether the instruction at `pc` is the program's own and from C, C++ or Objective-C: a sum there is one of an `int` at least, whatever type it is made of or stored in. Swift has sums of one byte.
    pub fn is_c(&self, pc: u64) -> bool { self.returns(pc) == Returned::Widened && self.in_c.borrow().contains(&pc) }

    /// The line on which the function is declared that has the instruction at `pc`, whatever was put into it.
    pub fn begins_on(&self, pc: u64) -> Option<u32> {
        if let Some(&known) = self.begun.borrow().get(&pc) { return known; }
        let known = self.declared_on(pc);
        self.begun.borrow_mut().insert(pc, known);
        known
    }

    fn declared_on(&self, pc: u64) -> Option<u32> {
        if !(EXE_BASE..self.text_end).contains(&pc) { return None; }
        let mut of = function_of(&self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")])?)?.to_string();
        // The entry of a method, or of a function that was put into others as well, refers to the one that has it.
        for _ in 0..2 {
            if let Some(line) = refers_to(&of, "DW_AT_decl_line") { return line.parse().ok(); }
            let at = ["DW_AT_abstract_origin", "DW_AT_specification"].iter().find_map(|to| refers_to(&of, to))?.to_string();
            of = self.dwarfdump(&[&format!("--debug-info={at}")])?.split("DW_TAG_").nth(1)?.to_string();
        }
        refers_to(&of, "DW_AT_decl_line")?.parse().ok()
    }

    /// Where the `ret`s are of the function that has the instruction at `pc`, by the code in the program's file, whose dSYM this is. Empty where that isn't known.
    pub fn returns_of(&self, pc: u64) -> Vec<u64> {
        if !(EXE_BASE..self.text_end).contains(&pc) || self.dsym().is_err() { return Vec::new(); }
        let known = self.entries.borrow().get(&pc).cloned();
        let at = known.unwrap_or_else(|| {
            let at = self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")]).as_deref().and_then(crate::slots::subprogram_at);
            self.entries.borrow_mut().insert(pc, at.clone());
            at
        });
        let Some(at) = at else { return Vec::new() };
        if let Some(known) = self.rets.borrow().get(&at) { return known.clone(); }
        let Some(bytes) = self.image.as_ref().ok().and_then(|image| std::fs::read(image).ok()) else { return Vec::new() };
        let Some(code) = retrace_guest::try_slice_native(&bytes).ok() else { return Vec::new() };
        let Some(of) = self.dwarfdump(&[&format!("--debug-info={at}")]) else { return Vec::new() };
        let returns = |at: &u64| code.get((at - EXE_BASE) as usize..).and_then(|w| w.first_chunk()).is_some_and(|w| crate::slice::returns(u32::from_le_bytes(*w)));
        let found: Vec<u64> = crate::slots::addresses(&of).into_iter().filter(|&(low, high)| EXE_BASE <= low && high <= self.text_end).flat_map(|(low, high)| (low..high).step_by(4)).filter(returns).collect();
        self.rets.borrow_mut().insert(at, found.clone());
        found
    }

    /// How many bits the number has that the function returns which has the instruction at `pc`, in any language. `None` where nothing says, or it returns no number.
    pub fn bits_returned(&self, pc: u64) -> Option<u32> {
        if !(EXE_BASE..self.text_end).contains(&pc) { return None; }
        if let Some(&known) = self.bits.borrow().get(&pc) { return known; }
        let text = self.dwarfdump(&["--show-parents", &format!("--lookup={pc:#x}")]);
        let known = text.as_deref().and_then(function_of).and_then(|of| self.returned_bits(of.to_string()));
        self.bits.borrow_mut().insert(pc, known);
        known
    }

    /// How many bits the number has that a function returns whose entry `dwarfdump` printed. `None` where it returns none, or more than one.
    fn returned_bits(&self, mut of: String) -> Option<u32> {
        let entry = |at: &str| self.dwarfdump(&["--show-children", &format!("--debug-info={at}")]);
        // A method's type is where it is declared, and one that was put into others as well has its own entry for that.
        for _ in 0..2 {
            let Some(at) = ["DW_AT_abstract_origin", "DW_AT_specification"].iter().find_map(|to| refers_to(&of, to)) else { break };
            of = entry(at)?.split("DW_TAG_").nth(1)?.to_string();
        }
        for _ in 0..TYPES_MAX {
            let text = refers_to(&of, "DW_AT_type").and_then(entry)?;
            match type_of(&text)? { Type::Bits(bits) => return Some(bits), Type::Of(next) => of = next.to_string() }
        }
        None
    }

    /// Per-pc `(absolute file, line)` for pcs inside the executable and `None` for the rest, plus at most one note
    /// explaining an absence. The line is that of the function whose symbol holds the instruction (`Located::line`).
    pub fn lines(&self, pcs: &[u64]) -> (Vec<Option<(String, u32)>>, Option<String>) {
        let (found, note) = self.located(pcs);
        (found.into_iter().map(|l| l.line).collect(), note)
    }

    /// `lines`, with the function that was put into another one and holds the pc, where there is one. One `atos` run per call at the most, over only the pcs inside the executable that it was
    /// not asked about before: what it says of a pc is kept, that it has no line too.
    pub fn located(&self, pcs: &[u64]) -> (Vec<Located>, Option<String>) {
        let none = vec![Located::default(); pcs.len()];
        let inside: Vec<u64> = pcs.iter().copied().filter(|pc| (EXE_BASE..self.text_end).contains(pc)).collect();
        if inside.is_empty() { return (none, None); }
        let dsym = match self.dsym() { Ok(d) => d, Err(note) => return (none, note) };
        let mut new: Vec<u64> = inside.into_iter().filter(|pc| !dsym.located.borrow().contains_key(pc)).collect();
        new.sort_unstable();
        new.dedup();
        if !new.is_empty() {
            let mut cmd = Command::new("/usr/bin/atos");
            cmd.args(["-fullPath", "-i", "-o"]).arg(&dsym.bundle).args(["-arch", dsym.arch, "-l", &format!("{EXE_BASE:#x}")]);
            for pc in &new { cmd.arg(format!("{pc:#x}")); }
            // Where it does not answer, the whole call has no line and says why, and the next one asks again.
            let res = match tool::run(&mut cmd, None, tool::ATOS_SECS) {
                Ok(r) if r.status.success() => r,
                Ok(r) => return (none, Some(format!("atos is not available: {}", String::from_utf8_lossy(&r.stderr).trim()))),
                Err(ToolError::Spawn(e)) => return (none, Some(format!("atos is not available: {e}"))),
                Err(ToolError::TimedOut) => return (none, Some(format!("atos timed out after {} s", tool::ATOS_SECS))),
            };
            let Some(found) = blocks(new.len(), &String::from_utf8_lossy(&res.stdout)) else { return (none, Some(NO_LINE.to_string())) };
            dsym.located.borrow_mut().extend(new.into_iter().zip(found));
        }
        let known = dsym.located.borrow();
        let out: Vec<Located> = pcs.iter().map(|pc| known.get(pc).cloned().unwrap_or_default()).collect();
        let note = if out.iter().any(|l| l.line.is_some() || l.inlined.is_some()) { None } else { Some(NO_LINE.to_string()) };
        (out, note)
    }
}

/// Whether the compile unit in what `dwarfdump --lookup` printed for an address was built with optimisation, which rustc and clang write in the unit. `None`
/// when no unit has a line for the address, when there are two that differ, and for a unit that does not say it and would not have said it either way.
///
/// rustc always writes it. clang writes it only when it tunes for lldb, as `-g` does on a Mac and `-ggdb` does not, and then it writes where the SDK is too,
/// which it does at every level (Apple clang 21). What another compiler does is not known.
fn unit_is_optimised(text: &str) -> Option<bool> {
    if !text.lines().any(|l| l.starts_with("Line info:")) { return None; }
    // Each entry starts at its `DW_TAG_` line. A function has the flag too, and is another entry.
    let mut units = text.split("DW_TAG_").filter(|entry| entry.starts_with("compile_unit")).map(|unit| {
        let has = |attribute: &str, value: &str| unit.lines().any(|l| l.trim_start().starts_with(attribute) && l.contains(value));
        if has("DW_AT_APPLE_optimized", "(true)") { return Some(true); }
        (has("DW_AT_producer", "(rustc version ") || has("DW_AT_LLVM_sysroot", "") || has("DW_AT_APPLE_sdk", "")).then_some(false)
    });
    let first = units.next()??;
    units.all(|other| other == Some(first)).then_some(first)
}

/// The number of the entry of the function that holds the address that `dwarfdump --lookup` was asked about, where that one was put into another: of the innermost.
fn put_in(text: &str) -> Option<&str> {
    let last = text.split("DW_TAG_").filter(|entry| entry.starts_with("inlined_subroutine") || entry.starts_with("subprogram")).last()?;
    refers_to(last, "DW_AT_abstract_origin").filter(|_| last.starts_with("inlined_subroutine"))
}

/// The entry of the function that holds the address that `dwarfdump --lookup` was asked about, and not one that was put into it.
fn function_of(text: &str) -> Option<&str> { text.split("DW_TAG_").filter(|entry| entry.starts_with("subprogram")).last() }

/// `takes_none_below`, of what `dwarfdump --show-children` printed of a function's entry. A struct is long where each of its members is; `entry` gives what is printed of its type.
fn takes_only_long(text: &str, bytes: u32, entry: impl Fn(&str) -> Option<String>) -> bool {
    const OF_8: [&str; 11] = ["i64", "u64", "isize", "usize", "long", "unsigned long", "long long", "unsigned long long", "int64_t", "uint64_t", "size_t"];
    const OF_4: [&str; 6] = ["i32", "u32", "int", "unsigned int", "int32_t", "uint32_t"];
    let is_long = |l: &str| {
        let name = l.split('"').nth(1).unwrap_or("");
        OF_8.contains(&name) || bytes <= 4 && OF_4.contains(&name) || name.ends_with('*') || name.starts_with('&')
    };
    let has_long = |l: &str| {
        let of = refers_to(l, "DW_AT_type").and_then(&entry);
        // An enum with a number in it is a struct too, and has other members in each of its variants. A bitfield has the type of its word.
        of.is_some_and(|of| !["DW_TAG_variant_part", "DW_AT_bit_size"].iter().any(|not| of.contains(not)) && all_long(&of, ("DW_TAG_structure_type", "DW_TAG_member"), is_long).is_some_and(|members| members > 0))
    };
    all_long(text, ("DW_TAG_subprogram", "DW_TAG_formal_parameter"), |l| is_long(l) || has_long(l)).is_some()
}

/// How many children of the kind `tag` the entry of `text` has, which has to be an `own`, where the line that says the type of each is `long`. A child is one step further in than its entry.
fn all_long(text: &str, (own, tag): (&str, &str), long: impl Fn(&str) -> bool) -> Option<usize> {
    let depth = |l: &str| l.split_once(':').map(|(_, rest)| rest.len() - rest.trim_start().len());
    let mut lines = text.lines().skip_while(|l| !l.contains("DW_TAG_"));
    let of = lines.next().filter(|l| l.contains(own)).and_then(depth)?;
    let (mut children, mut asked) = (0, false);
    for l in lines {
        if l.contains("DW_TAG_") {
            if asked { return None; }
            asked = l.contains(tag) && depth(l) == Some(of + 2);
        } else if asked && l.trim_start().starts_with("DW_AT_type") {
            if !long(l) { return None; }
            (children, asked) = (children + 1, false);
        }
    }
    (!asked).then_some(children)
}

/// What a function returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Returned {
    /// One number of so many bits, by a function of Rust's, which leaves anything above it in the register.
    Bits(u32),
    /// Another language's function, or one outside the program, widened its result itself, as Apple's arm64 has it.
    Widened,
    /// Several numbers, or nothing says what.
    Unknown,
}

/// How many types that are made of one another are followed: a typedef, a const, a struct of one member.
const TYPES_MAX: usize = 8;

/// A type by its entry: so many bits, or the entry that has the type which it is made of.
#[derive(Debug, PartialEq, Eq)]
enum Type<'a> { Bits(u32), Of(&'a str) }

/// The type that `dwarfdump` printed with its children. `None` for a struct of more than one member, and for an enum whose variants have some: those come back in more than one part.
fn type_of(text: &str) -> Option<Type<'_>> {
    let mut entries = text.split("DW_TAG_").skip(1);
    let first = entries.next()?;
    match first.split_whitespace().next()? {
        "base_type" | "enumeration_type" | "pointer_type" => {
            let size = first.lines().find_map(|l| l.trim_start().strip_prefix("DW_AT_byte_size")?.strip_prefix("\t("))?.split(')').next()?;
            u32::from_str_radix(size.strip_prefix("0x")?, 16).ok()?.checked_mul(8).map(Type::Bits)
        }
        "typedef" | "const_type" | "volatile_type" => Some(Type::Of(first)),
        "structure_type" => {
            let rest: Vec<&str> = entries.collect();
            let mut members = rest.iter().filter(|entry| entry.starts_with("member"));
            let one = members.next().filter(|_| members.next().is_none())?;
            (!rest.iter().any(|entry| entry.starts_with("variant") || entry.starts_with("structure_type"))).then_some(Type::Of(one))
        }
        _ => None,
    }
}

/// Whether the units in what `dwarfdump --lookup` printed for an address say their language, and none is Rust.
fn is_of_another_language(text: &str) -> bool {
    let mut said = languages(text).peekable();
    said.peek().is_some() && said.all(|l| !l.contains("DW_LANG_Rust"))
}

/// The line with the language of each compile unit in what `dwarfdump` printed.
fn languages(text: &str) -> impl Iterator<Item = &str> {
    text.split("DW_TAG_").filter(|entry| entry.starts_with("compile_unit")).filter_map(|unit| unit.lines().find(|l| l.trim_start().starts_with("DW_AT_language")))
}

/// The number of the entry that `attribute` of another one refers to.
fn refers_to<'a>(entry: &'a str, attribute: &str) -> Option<&'a str> {
    entry.lines().find_map(|l| l.trim_start().strip_prefix(attribute)?.strip_prefix("\t("))?.split([' ', ')']).next()
}

/// How many bits the integer has, and whether it has a sign, that a function returns whose entry `dwarfdump` printed, if it is one of core's `wrapping_...` or `unchecked_...` of an integer.
fn wrapping_type(text: &str) -> Option<(u32, bool)> {
    let has = |name: &str| text.lines().find_map(|l| l.trim_start().strip_prefix(name)?.strip_prefix("\t("));
    let name = has("DW_AT_name")?;
    if !["\"wrapping_", "\"unchecked_"].iter().any(|of| name.starts_with(of)) || !has("DW_AT_decl_file")?.contains("/library/core/src/num/") { return None; }
    let ty = has("DW_AT_type")?.split('"').nth(1)?;
    let bits = match ty.get(1..)? { "8" => 8, "16" => 16, "32" => 32, "64" | "size" => 64, _ => return None };
    match &ty[..1] { "u" => Some((bits, false)), "i" => Some((bits, true)), _ => None }
}

/// The `-arch` name of the slice `resolve_image` checked (`try_slice_native`: arm64e when the file has one, else
/// arm64), from that slice's `cpusubtype`.
pub(crate) fn arch_of(bytes: &[u8]) -> Option<&'static str> {
    let thin = retrace_guest::try_slice_native(bytes).ok()?;
    let sub = u32::from_le_bytes(thin.get(8..12)?.try_into().ok()?);
    Some(if sub & 0x00ff_ffff == retrace_arch::CPU_SUBTYPE_ARM64E { "arm64e" } else { "arm64" })
}

/// Whether `bundle` holds a DWARF file whose `LC_UUID` is `want` (any DWARF file when `want` is `None`).
fn dsym_matches(bundle: &Path, want: Option<[u8; 16]>) -> bool {
    let Ok(rd) = std::fs::read_dir(bundle.join("Contents/Resources/DWARF")) else { return false };
    rd.flatten().any(|e| match want {
        None => true,
        Some(w) => std::fs::read(e.path()).ok().and_then(|b| retrace_guest::file_uuid(&b)) == Some(w),
    })
}

/// The dSYM for `image`: the one beside it when it carries `want`, else a fresh one from `dsymutil` in a private
/// temp directory. `Err` is the note. Never the image itself: see the module's header.
fn make_dsym(image: &Path, want: Option<[u8; 16]>) -> Result<Dsym, String> {
    let bytes = std::fs::read(image).map_err(|_| format!("{} was not found", image.display()))?;
    if want.is_some() && retrace_guest::file_uuid(&bytes) != want {
        return Err(REBUILT.into());
    }
    let arch = arch_of(&bytes).ok_or_else(|| format!("{} is not an arm64 Mach-O", image.display()))?;
    let mut beside = image.as_os_str().to_owned();
    beside.push(".dSYM");
    let beside = PathBuf::from(beside);
    if want.is_some() && dsym_matches(&beside, want) {
        return Ok(Dsym { bundle: beside, arch, _scratch: None, located: RefCell::default() });
    }
    make_dsym_with(Path::new("/usr/bin/dsymutil"), image, want, arch, tool::DSYMUTIL_SECS)
}

/// `dsymutil <image> -o <scratch>/<name>.dSYM`, with the tool's path and bound given (a test passes a missing one).
fn make_dsym_with(dsymutil: &Path, image: &Path, want: Option<[u8; 16]>, arch: &'static str, secs: u64) -> Result<Dsym, String> {
    let scratch = Scratch::new()?;
    let name = image.file_name().map_or_else(|| "image".into(), |n| n.to_string_lossy().into_owned());
    let bundle = scratch.0.join(format!("{name}.dSYM"));
    let mut cmd = Command::new(dsymutil);
    cmd.arg(image).arg("-o").arg(&bundle);
    match tool::run(&mut cmd, None, secs) {
        Ok(r) if r.status.success() => {}
        Ok(r) => {
            let err = String::from_utf8_lossy(&r.stderr);
            let first = err.lines().map(str::trim).find(|l| !l.is_empty())
                .map_or_else(|| format!("exit status {}", r.status), str::to_string);
            return Err(format!("dsymutil failed: {first}"));
        }
        Err(ToolError::Spawn(e)) => return Err(format!("dsymutil is not available: {e}")),
        Err(ToolError::TimedOut) => return Err(format!("dsymutil timed out after {secs} s")),
    }
    if !dsym_matches(&bundle, want) {
        // The file changed between the UUID check and dsymutil's read, or dsymutil wrote nothing.
        return Err(if bundle.exists() { REBUILT.into() }
            else { "dsymutil failed: it wrote no dSYM".into() });
    }
    Ok(Dsym { bundle, arch, _scratch: Some(scratch), located: RefCell::default() })
}

/// Ruling P12: the note when the image is trusted and atos ran but gave no `(file:line)` for any queried pc.
/// Rust's std is linked into the executable's text, so this never claims the binary lacks debug info.
pub const NO_LINE: &str = "no line information at this address";
/// The note when the file at the recorded path is another program now.
pub const REBUILT: &str = "the binary changed since the recording";

/// What each block of `atos -i`'s output says, by order, for the `asked` pcs. A block is one line for each function
/// at the pc, the innermost first, and an empty line after them; for a pc `atos` knows nothing of, the only line is
/// empty too. The match is by position alone, so output with another count of blocks than the pcs asked for is dropped
/// whole (`None`), rather than a line given to the wrong pc.
fn blocks(asked: usize, text: &str) -> Option<Vec<Located>> {
    let mut lines = text.lines();
    let mut found = Vec::new();
    while let Some(first) = lines.next() {
        let mut frames = vec![first];
        loop {
            match lines.next()? {
                "" => break,
                l => frames.push(l),
            }
        }
        found.push(block(&frames));
    }
    (found.len() == asked).then_some(found)
}

/// Of the functions at one pc, the last line is that of the symbol. The first of the others that is the program's own and
/// has a line is named for the pc: one with line 0 is passed over, and so is one of a trait that is mostly derived.
fn block(frames: &[&str]) -> Located {
    let Some((symbol, put_in)) = frames.split_last() else { return Located::default() };
    let own = |l: &&str| {
        let (file, line) = parse_atos_line(l).filter(|(file, _)| !of_a_library(file))?;
        let function = crate::demangle::of_atos(l.split_once(" (in ")?.0);
        (!of_a_derived_trait(&function)).then_some(Inlined { function, file, line })
    };
    // Where the symbol's own function is the program's and none put into it is, that one is named, as before.
    Located { line: parse_atos_line(symbol), inlined: put_in.iter().find_map(own) }
}

/// Whether a function is one that `#[derive]` can write. The line of such a one is that of the `#[derive]`, which says nothing: what is asked about is the
/// line that compares or clones, as `p == q`. A written `impl` of these traits is told by the line that calls it too.
fn of_a_derived_trait(function: &str) -> bool {
    let of = function.split_once(" as ").map_or("", |(_, of)| of);
    ["core::cmp::", "core::clone::Clone>", "core::hash::Hash>", "core::default::Default>", "core::fmt::Debug>"].iter().any(|t| of.starts_with(t))
}

/// Whether a source file is the Rust distribution's, a dependency's, or a header of Apple's SDK or of the compiler, as `htons` of C has its shifts in, and not the program's.
pub fn of_a_library(file: &str) -> bool {
    ["/rustc/", "/rustlib/", "/.cargo/registry/", "/.cargo/git/", ".sdk/usr/", ".xctoolchain/usr/", "/CommandLineTools/usr/"].iter().any(|dir| file.contains(dir))
}

/// `resolve_image`'s stderr line, as the note of a session that has no trusted image.
fn note_of(line: &str) -> Option<String> {
    if line.contains("its UUID differs") { return Some(REBUILT.into()); }
    if let Some(i) = line.find(" was not found") {
        return Some(format!("{} was not found", line["retrace: ".len().min(i)..i].trim()));
    }
    if line.is_empty() { None } else { Some(line.trim_start_matches("retrace: ").to_string()) }
}

/// The `(file, line)` of one `atos -fullPath` output line: its last `(<absolute path>:<line>)` group. A line
/// without one (`__rustc::rust_panic (in x) + 0`, or a bare address) is `None`.
///
/// Two locations a dSYM holds are not lines in a file on this machine, and are `None` too (measured on the ledger's
/// dSYM): line 0, DWARF's "no source line" (`core::panicking::assert_failed_inner`), and a path under `/rustc/`,
/// the prefix Rust's prebuilt standard library is compiled under (`/rustc/<commit>/library/std/src/panicking.rs`),
/// which exists on no machine. `atos` over the executable never gave either, so a frame in the precompiled standard
/// library has no line, as before (Ruling P12), while generic standard-library code compiled into the program keeps
/// the toolchain's real path.
pub fn parse_atos_line(l: &str) -> Option<(String, u32)> {
    let l = l.trim_end().strip_suffix(')')?;
    let start = l.rfind(" (/")? + 3 - 1; // the '/' that opens the path
    let (path, line) = l[start..].rsplit_once(':')?;
    let line: u32 = line.parse().ok().filter(|&n| n > 0)?;
    if path.starts_with("/rustc/") { return None; }
    Some((path.to_string(), line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_own_function_of_a_block_is_named_and_the_line_is_the_symbol_s() {
        let text = "core::hint::black_box::h97f322ce189021c2 (in t) (/u/lib/rustlib/src/rust/library/core/src/hint.rs:491)\n\
                    t::deep::h0123456789abcdef (in t) (/w/t.rs:0)\n\
                    t::main::_$u7b$$u7b$closure$u7d$$u7d$::h3496f17ede5c40a8 (in t) (/w/t.rs:13)\n\
                    core::ops::function::FnOnce::call_once::h0123456789abcdef (in t) (/u/lib/rustlib/src/rust/library/core/src/ops/function.rs:250)\n\
                    \n\
                    \n\
                    \n\
                    t::main::h0123456789abcdef (in t) (/w/t.rs:11)\n\
                    \n";
        let found = blocks(3, text).unwrap();
        assert_eq!(found[0].line.as_ref().map(|(_, l)| *l), Some(250));
        assert_eq!(found[0].inlined, Some(Inlined { function: "t::main::{{closure}}".into(), file: "/w/t.rs".into(), line: 13 }));
        assert_eq!(found[1], Located::default());
        assert_eq!(found[2], Located { line: Some(("/w/t.rs".into(), 11)), inlined: None });
        assert_eq!(blocks(2, text), None, "a count that does not match");
        // `p == q` in `same`, of a type with `#[derive(PartialEq)]` at line 3: the line is that of `same`. An operator of the program's own has its own.
        let of = |of: &str| format!("_$LT$t..Two$u20$as$u20$core..{of}::h0123456789abcdef (in t) (/w/t.rs:3)\nt::same::h0123456789abcdef (in t) (/w/t.rs:9)\n\n");
        let eq = blocks(1, &of("cmp..PartialEq$GT$::eq")).unwrap().remove(0);
        assert_eq!(eq, Located { line: Some(("/w/t.rs".into(), 9)), inlined: None });
        let add = blocks(1, &of("ops..arith..Add$GT$::add")).unwrap().remove(0);
        assert_eq!(add.inlined, Some(Inlined { function: "<t::Two as core::ops::arith::Add>::add".into(), file: "/w/t.rs".into(), line: 3 }));
    }
    #[test]
    fn a_located_line_gives_its_file_and_line() {
        assert_eq!(
            parse_atos_line("rt_probe::tests::fails_on_purpose::h64099bb73bd71502 (in rt_probe-92534031f5c95304) (/a/b/src/lib.rs:21)"),
            Some(("/a/b/src/lib.rs".to_string(), 21)));
    }
    #[test]
    fn a_line_without_a_location_is_none() {
        assert_eq!(parse_atos_line("__rustc::rust_panic (in x) + 0"), None);
        assert_eq!(parse_atos_line("0x100000e70"), None);
    }
    #[test]
    fn line_zero_and_rustc_s_virtual_paths_are_no_location() {
        assert_eq!(parse_atos_line("core::panicking::assert_failed_inner (in x) (/Users/u/.rustup/toolchains/t/lib/rustlib/src/rust/library/core/src/panicking.rs:0)"), None);
        assert_eq!(parse_atos_line("__rustc::rust_panic (in x) (/rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:885)"), None);
        // The toolchain's real path, for generic code compiled into the program, stays.
        assert_eq!(parse_atos_line("core::panicking::assert_failed (in x) (/Users/u/.rustup/toolchains/t/lib/rustlib/src/rust/library/core/src/panicking.rs:394)"),
                   Some(("/Users/u/.rustup/toolchains/t/lib/rustlib/src/rust/library/core/src/panicking.rs".to_string(), 394)));
    }
    #[test]
    fn a_path_with_parentheses_takes_the_last_group() {
        assert_eq!(parse_atos_line("f (in x) (/a (b)/c(d)/src/lib.rs:7)"), Some(("/a (b)/c(d)/src/lib.rs".to_string(), 7)));
        assert_eq!(parse_atos_line("f (in x) (/a/(b)/src/lib.rs:7)"), Some(("/a/(b)/src/lib.rs".to_string(), 7)));
    }
    #[test]
    fn notes_map_the_resolver_lines() {
        assert_eq!(note_of("retrace: ./p is not the program that was recorded (its UUID differs) - symbols are not loaded; pass --exe <path> to name the right file").as_deref(),
                   Some("the binary changed since the recording"));
        assert_eq!(note_of("retrace: ./p was not found - symbols are not loaded; pass --exe <path> to name the right file").as_deref(),
                   Some("./p was not found"));
        assert_eq!(note_of(""), None);
    }
    /// The line of each of `asked` pcs, by what `atos -i` printed.
    fn lines_of(asked: usize, text: &str) -> Option<Vec<Option<(String, u32)>>> {
        blocks(asked, text).map(|found| found.into_iter().map(|l| l.line).collect())
    }
    #[test]
    fn a_symbol_without_a_location_has_no_line() {
        assert_eq!(lines_of(1, "__rustc::rust_panic (in x) + 0\n\n"), Some(vec![None]));
        assert_eq!(lines_of(2, "f (in x) (/a/b.rs:3)\n\ng (in x) + 4\n\n"), Some(vec![Some(("/a/b.rs".to_string(), 3)), None]));
    }
    #[test]
    fn output_of_another_count_of_blocks_is_dropped_whole() {
        // One block short, or one over: no frame gets a line that might be another frame's.
        assert_eq!(lines_of(2, "f (in x) (/a/b.rs:3)\n\n"), None);
        assert_eq!(lines_of(2, "f (in x) (/a/b.rs:3)\n\ng (in x) (/a/c.rs:4)\n\nwarning\n\n"), None);
        // Output that stops in a block.
        assert_eq!(lines_of(1, "f (in x) (/a/b.rs:3)\n"), None);
    }
    #[test]
    fn what_atos_said_of_a_pc_is_kept() {
        let want = retrace_guest::file_uuid(&std::fs::read(retrace_guest::CUTS).unwrap());
        let mut m = SourceMap::new(Ok(retrace_guest::CUTS.to_string()), want, EXE_BASE + 0x100_0000);
        // From the first page of the program's code on, some with a line and some without.
        let pcs: Vec<u64> = (0..256).map(|i| EXE_BASE + 0x4000 + 0x400 * i).collect();
        let (lines, note) = m.lines(&pcs);
        assert!(note.is_none() && lines.iter().any(Option::is_some), "{note:?}");
        let Some(at) = lines.iter().position(Option::is_none) else { panic!("every pc has a line") };
        // With nothing left to ask, all of it is still known: in another order, twice, and the note where none has a line.
        let Some(Ok(dsym)) = m.dsym.get_mut() else { panic!("no dSYM") };
        dsym.bundle = PathBuf::from("/nonexistent.dSYM");
        assert_eq!(m.lines(&pcs), (lines.clone(), None));
        let (back, twice): (Vec<u64>, Vec<_>) = pcs.iter().rev().chain(&pcs).copied().zip(lines.iter().rev().chain(&lines).cloned()).unzip();
        assert_eq!(m.lines(&back), (twice, None));
        assert_eq!(m.lines(&[pcs[at], 0x1000]), (vec![None, None], Some("no line information at this address".to_string())));
    }
    #[test]
    fn pcs_outside_the_executable_cost_no_atos_run() {
        let m = SourceMap::new(Err(String::new()), None, EXE_BASE + 0x4000);
        assert_eq!(m.lines(&[0x1000, EXE_BASE + 0x4000]), (vec![None, None], None));
    }
    #[test]
    fn the_arch_is_the_checked_slice_s() {
        assert_eq!(arch_of(&std::fs::read(retrace_guest::CRASHY).unwrap()), Some("arm64"));
        // A universal Apple binary: the arm64e slice, as `try_slice_native` picks it.
        assert_eq!(arch_of(&std::fs::read("/bin/ls").unwrap()), Some("arm64e"));
    }
    #[test]
    fn a_missing_dsymutil_gives_no_lines_and_says_so() {
        let e = make_dsym_with(Path::new("/nonexistent/dsymutil"), Path::new(retrace_guest::CRASHY), None, "arm64", 5).err();
        assert!(e.as_deref().is_some_and(|e| e.starts_with("dsymutil is not available: ")), "{e:?}");
    }
    #[test]
    fn a_failing_dsymutil_names_its_first_stderr_line() {
        // `/usr/bin/false` exits 1 with no stderr: the status stands in for the line.
        let e = make_dsym_with(Path::new("/usr/bin/false"), Path::new(retrace_guest::CRASHY), None, "arm64", 5).err();
        assert!(e.as_deref().is_some_and(|e| e.starts_with("dsymutil failed: exit status")), "{e:?}");
    }
    #[test]
    fn a_made_dsym_carries_the_image_s_uuid_and_goes_with_its_map() {
        let want = retrace_guest::file_uuid(&std::fs::read(retrace_guest::CRASHY).unwrap());
        let d = make_dsym(Path::new(retrace_guest::CRASHY), want).unwrap_or_else(|e| panic!("{e}"));
        let dir = d._scratch.as_ref().expect("a scratch directory").0.clone();
        assert!(dir.file_name().unwrap().to_string_lossy().starts_with("retrace-dsym-"), "{}", dir.display());
        assert!(dsym_matches(&d.bundle, want));
        drop(d);
        assert!(!dir.exists(), "{} outlived its map", dir.display());
        // Another image's UUID is refused, before dsymutil runs.
        assert_eq!(make_dsym(Path::new(retrace_guest::HELLO_DYN), want).err().as_deref(), Some("the binary changed since the recording"));
    }

    /// What `dwarfdump --lookup` prints for an address in a function of a unit that `producer` made, with the attributes `more`.
    fn looked_up(producer: &str, more: &str) -> String {
        format!("x.dSYM/Contents/Resources/DWARF/x:\tfile format Mach-O arm64\n0x00000000: Compile Unit: length = 0x000181bf, format = DWARF32, version = 0x0004\n\n\
                 0x0000000b: DW_TAG_compile_unit\n              DW_AT_producer\t(\"{producer}\")\n              DW_AT_name\t(\"/w/a.rs/@/a.40902bcfe13f7884-cgu.0\")\n{more}              DW_AT_low_pc\t(0x0000000100000888)\n\n\
                 0x00014ec8:   DW_TAG_subprogram\n                DW_AT_name\t(\"pick\")\n                DW_AT_APPLE_optimized\t(true)\n\
                 Line info: file 'a.rs', line 193, column 5, start file 'a.rs', start line 192\n")
    }
    #[test]
    fn a_sum_that_wraps_has_the_type_of_the_function_of_cores_that_it_is_in() {
        let of = |tag: &str| format!("0x0000000b: DW_TAG_compile_unit\n              DW_AT_producer\t(\"clang LLVM (rustc version 1.95.0)\")\n\n0x00009d8f:   DW_TAG_{tag}\n\
            \x20               DW_AT_abstract_origin\t(0x000008e7 \"_RNvMs6_NtCsl8K0bEFm1U0_4core3numm12wrapping_add\")\n                DW_AT_low_pc\t(0x0000000100014564)\n\
            Line info: file 'uint_macros.rs', line 2457, column 13, start file 'uint_macros.rs', start line 2456\n");
        assert_eq!([put_in(&of("inlined_subroutine")), put_in(&of("subprogram")), put_in(&of("lexical_block"))], [Some("0x000008e7"), None, None]);
        let entry = |name: &str, file: &str, ty: &str| format!("0x000008e7: DW_TAG_subprogram\n              DW_AT_linkage_name\t(\"_RNvMs6\")\n              DW_AT_name\t(\"{name}\")\n\
            \x20             DW_AT_decl_file\t(\"{file}\")\n              DW_AT_type\t(0x0000c649 \"{ty}\")\n              DW_AT_inline\t(DW_INL_inlined)\n");
        let core = "/rustc/59807616e/library/core/src/num/uint_macros.rs";
        assert_eq!(["u8", "i16", "u32", "usize", "isize", "f64", "*const u8"].map(|ty| wrapping_type(&entry("wrapping_add", core, ty))), [Some((8, false)), Some((16, true)), Some((32, false)), Some((64, false)), Some((64, true)), None, None]);
        assert_eq!([("unchecked_sub", core), ("add", core), ("wrapping_add", "/w/src/num.rs")].map(|(name, file)| wrapping_type(&entry(name, file, "u16"))), [Some((16, false)), None, None]);
        assert_eq!((refers_to(&of("subprogram"), "DW_AT_abstract_origin"), refers_to(&entry("add", core, "u8"), "DW_AT_specification")), (Some("0x000008e7"), None));
    }

    #[test]
    fn a_function_returns_what_the_entry_of_its_type_says() {
        let text = "0x0000000b: DW_TAG_compile_unit\n              DW_AT_language\t(DW_LANG_Rust)\n\n0x00000100:   DW_TAG_subprogram\n                DW_AT_name\t(\"dec\")\n                DW_AT_type\t(0x0000002a \"u8\")\n\n\
            0x00000140:     DW_TAG_inlined_subroutine\n                  DW_AT_abstract_origin\t(0x000008e7 \"wrapping_sub\")\nLine info: file 'a.rs', line 3\n";
        let of = function_of(text).unwrap();
        assert_eq!((refers_to(of, "DW_AT_type"), refers_to(of, "DW_AT_abstract_origin")), (Some("0x0000002a"), None));
        assert_eq!([text.to_string(), text.replace("Rust", "C11"), text.replace("DW_AT_language", "DW_AT_name")].map(|text| is_of_another_language(&text)), [false, true, false]);
        let entry = |tag: &str, rest: &str| format!(".debug_info contents:\n\n0x0000002a: DW_TAG_{tag}\n              DW_AT_name\t(\"T\")\n              DW_AT_byte_size\t(0x02)\n{rest}\n");
        assert_eq!(["base_type", "enumeration_type", "array_type"].map(|tag| type_of(&entry(tag, "")) == Some(Type::Bits(16))), [true, true, false]);
        // Id(u32), which has the type of its one member, and what comes back in two parts: (u8, u16), Option<u8>.
        let member = "\n0x00000030:   DW_TAG_member\n                DW_AT_name\t(\"__0\")\n                DW_AT_type\t(0x00000088 \"u32\")\n";
        let one = entry("structure_type", &format!("{member}\n0x00000040:   NULL\n"));
        let Some(Type::Of(of)) = type_of(&one) else { panic!("one member") };
        assert_eq!(refers_to(of, "DW_AT_type"), Some("0x00000088"));
        assert!([member.repeat(2), format!("\n0x00000030:   DW_TAG_variant_part\n{member}")].iter().all(|rest| type_of(&entry("structure_type", rest)).is_none()));
    }

    #[test]
    fn a_unit_is_optimised_when_it_says_so_and_not_only_when_it_would_have() {
        const FLAG: &str = "              DW_AT_APPLE_optimized\t(true)\n";
        const RUSTC: &str = "clang LLVM (rustc version 1.95.0 (59807616e 2026-04-14))";
        const CLANG: &str = "Apple clang version 21.0.0 (clang-2100.4.1.1)";
        let of = |producer: &str, more: &str| unit_is_optimised(&looked_up(producer, more));
        // The flag of a function in it is not the unit's.
        assert_eq!([of(RUSTC, FLAG), of(RUSTC, "")], [Some(true), Some(false)]);
        // What clang writes with `-g` at every level, one or the other here, and not with `-ggdb`, which says nothing of `-O2` either.
        let tuned = ["              DW_AT_LLVM_sysroot\t(\"/S/MacOSX.sdk\")\n", "              DW_AT_APPLE_sdk\t(\"MacOSX.sdk\")\n"];
        for sdk in tuned { assert_eq!([of(CLANG, &format!("{sdk}{FLAG}")), of(CLANG, sdk)], [Some(true), Some(false)], "{sdk}"); }
        assert_eq!([of(CLANG, FLAG), of(CLANG, ""), of("GNU C17 15.2.0 -O2", "")], [Some(true), None, None]);
        assert_eq!(unit_is_optimised("x.dSYM/Contents/Resources/DWARF/x:\tfile format Mach-O arm64\n"), None, "no unit holds the address");
        assert_eq!(unit_is_optimised(&looked_up(RUSTC, "").replace("Line info:", "")), None, "a unit without a line for it");
        let two = |a: String, b: String| unit_is_optimised(&format!("{a}{b}"));
        assert_eq!(two(looked_up(RUSTC, ""), looked_up(RUSTC, FLAG)), None, "two units that differ");
        assert_eq!(two(looked_up(RUSTC, ""), looked_up(CLANG, "")), None, "one of two is not known");
    }
    #[test]
    fn whether_an_address_is_in_optimised_code_is_its_units_and_not_the_images() {
        let ask = |program: &str, function: &str| {
            let bytes = std::fs::read(program).unwrap();
            let syms = retrace_core::symbols::Symbols::from_exec(&bytes, &[]);
            let (pc, _) = syms.iter_all().find(|(_, name)| name.contains(function)).unwrap_or_else(|| panic!("no {function} in {program}"));
            let m = SourceMap::new(Ok(program.to_string()), retrace_guest::file_uuid(&bytes), u64::MAX);
            (m.optimised(pc), m.optimised(pc), m.optimised(0x1000))
        };
        assert_eq!(ask(retrace_guest::CROSSCHASE, "10crosschase4pick17h"), (Some(false), Some(false), None));
        assert_eq!(ask(retrace_guest::CROSSCHASE_O, "10crosschase4pick17h"), (Some(true), Some(true), None));
        // The standard library in a debug build is optimised.
        assert_eq!(ask(retrace_guest::CROSSCHASE, "flt2dec8strategy5grisu19format_shortest_opt").0, Some(true));
        let m = SourceMap::new(Err(String::new()), None, u64::MAX);
        assert_eq!(m.optimised(EXE_BASE), None, "no image");
    }

    #[test]
    fn a_function_takes_no_short_number_where_each_parameter_is_long_or_a_pointer() {
        // Pair { lo: u32, hi: u32 }, one with a u16 in it, one with none, and an Option<u32>
        let of = |tag: &str, members: &[&str], more: &str| Some(members.iter().fold(format!("0x00000088: {tag}\n              DW_AT_name\t(\"Pair\")\n{more}"), |text, ty| {
            format!("{text}\n0x00000090:   DW_TAG_member\n                DW_AT_type\t(0x00000099 \"{ty}\")\n")
        }));
        let taken = "0x0000002a:   DW_TAG_subprogram\n\n0x00000040:     DW_TAG_formal_parameter\n                  DW_AT_type\t(0x00000088 \"Pair\")\n";
        let asks = |bytes: u32, of: Option<String>| takes_only_long(taken, bytes, |at| of.clone().filter(|_| at == "0x00000088"));
        let (own, both) = ("DW_TAG_structure_type", ["u32", "u32"]);
        assert_eq!([asks(4, of(own, &both, "")), asks(8, of(own, &both, "")), asks(8, of(own, &["u64"], "")), asks(4, of(own, &["u32", "u16"], "")), asks(4, of(own, &[], "")), asks(4, of("DW_TAG_union_type", &both, "")),
            asks(4, of(own, &["u32"], "\n0x0000008c:   DW_TAG_variant_part\n"))], [true, false, true, false, false, false, false]);
        let entry = |types: &[&str]| types.iter().fold("0x0000002a:   DW_TAG_subprogram\n                DW_AT_name\t(\"low\")\n".to_string(), |text, ty| {
            format!("{text}\n0x00000040:     DW_TAG_formal_parameter\n                  DW_AT_type\t(0x00000088 \"{ty}\")\n")
        });
        assert_eq!([&["i32"][..], &["&Rec", "u64"], &[], &["u8"], &["i32", "i16"], &["Id"]].map(|types| takes_only_long(&entry(types), 4, |_| None)), [true, true, true, false, false, false]);
        assert_eq!([&["i32"][..], &["&Rec", "u64"], &["usize", "u32"]].map(|types| takes_only_long(&entry(types), 8, |_| None)), [false, true, false]);
    }
}
