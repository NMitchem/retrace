//! `explain`: the pure parts. Which frame is the program's own, how big an operand of a primitive type is, how its
//! bytes read, and what lldb says an `assert_failed` instantiation's `left` is. The command itself, which needs the
//! debugger's cursor, is `Exec::cmd_explain` in `debug.rs`.

use crate::a64::{decode, effective_address, writes_back, Insn, Reg};
use crate::json::J;
use crate::slice::{cut_in_memory, cut_later, moved, span, widened, written_otherwise, written_v, zeros_above, Moved};

/// The size of a value of a primitive Rust type, as a last-write watch needs it; `None` for anything else.
pub fn primitive_size(rust_type: &str) -> Option<u64> {
    let t = rust_type.trim();
    // A pointer is 8 bytes unless its pointee is unsized (str, a slice, a trait object): that is a 16-byte fat pointer.
    for p in ["&mut ", "&", "*const ", "*mut "] {
        if let Some(pointee) = t.strip_prefix(p) {
            let pointee = pointee.trim();
            let slice = is_slice(pointee);
            return if pointee == "str" || slice || pointee.starts_with("dyn ") { None } else { Some(8) };
        }
    }
    match t {
        "bool" | "u8" | "i8" => Some(1),
        "u16" | "i16" => Some(2),
        "u32" | "i32" | "f32" | "char" => Some(4),
        "u64" | "i64" | "usize" | "isize" | "f64" => Some(8),
        _ => None,
    }
}

/// Whether a pointee type is a slice `[T]`: bracketed, with no `;` at bracket depth 1 (that would be an array `[T; N]`).
fn is_slice(t: &str) -> bool {
    if !(t.starts_with('[') && t.ends_with(']')) { return false; }
    let mut depth = 0;
    for c in t.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ';' if depth == 1 => return false,
            _ => {}
        }
    }
    true
}

/// A named field of a JSON object.
pub fn get<'a>(j: &'a J, key: &str) -> Option<&'a J> {
    let J::Obj(kv) = j else { return None };
    kv.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

pub fn get_str<'a>(j: &'a J, key: &str) -> Option<&'a str> {
    match get(j, key) { Some(J::Str(s)) => Some(s), _ => None }
}

pub fn get_u64(j: &J, key: &str) -> Option<u64> {
    match get(j, key) { Some(J::UInt(u)) => Some(*u), _ => None }
}

/// Function-name prefixes that are never the program's own code.
const RUNTIME: [&str; 8] = ["std::", "core::", "alloc::", "__rustc::", "rust_panic", "rust_begin_unwind", "panic_unwind", "test::"];

/// Whether a backtrace frame (as `bt` gives it, JSON) is in the program's own code: it has a name, is not in a
/// system library image (those frames carry `library`), and is not the Rust runtime or the test harness.
pub fn is_own_frame(frame: &J) -> bool {
    if get(frame, "library").is_some_and(|l| !matches!(l, J::Null)) { return false; }
    // A dependency fetched by cargo is not the program: its source sits under cargo's registry or git checkouts.
    if get_str(frame, "file").is_some_and(|f| f.contains("/.cargo/registry/") || f.contains("/.cargo/git/")) { return false; }
    let Some(name) = get_str(frame, "function") else { return false };
    // A name may print with a leading `<`, as in `<std::...>::f`, and a C symbol with one more underscore.
    // `<X as Y>::f` is the runtime's when either X or Y is.
    let inner = name.trim_start_matches('<');
    let parts: Vec<&str> = match inner.split_once(" as ") { Some((x, y)) => vec![x, y], None => vec![inner] };
    !parts.iter().any(|name| {
        let bare = name.strip_prefix('_').unwrap_or(name);
        RUNTIME.iter().any(|p| name.starts_with(p) || bare.starts_with(p))
    })
}

/// Whether a frame is the Rust runtime or a system library image: what a copy's backtrace may pass on its way up.
pub fn is_runtime_frame(frame: &J) -> bool {
    if get(frame, "library").is_some_and(|l| !matches!(l, J::Null)) { return true; }
    let Some(name) = get_str(frame, "function") else { return false };
    let inner = name.trim_start_matches('<');
    let parts: Vec<&str> = match inner.split_once(" as ") { Some((x, y)) => vec![x, y], None => vec![inner] };
    parts.iter().any(|name| {
        let bare = name.strip_prefix('_').unwrap_or(name);
        RUNTIME.iter().any(|p| name.starts_with(p) || bare.starts_with(p))
    })
}

/// Whether a frame is at a line of the program's own code: its code, with a file and line, outside the Rust distribution.
pub fn is_own_line(frame: &J) -> bool {
    is_own_frame(frame) && get_u64(frame, "line").is_some() && get_str(frame, "file").is_some_and(|p| !p.contains("/rustc/") && !p.contains("/rustlib/"))
}

/// The program's own line that made the copy a found store `lw` is: the store's own function when that is the program's
/// code with a line, else the first frame of its backtrace that is (a `memmove` called from `push_str`, say). Code in
/// the Rust distribution and in a dependency is never the program's. `{function, file, line, thread, position}`.
/// Of a program with no line information (`lw` has the note that says so) the function alone is named. A store of more than was asked about, whose own line may
/// be the one of what lies beside it, says so here too (`store`, `line_shared`).
pub fn own_copy(lw: &J) -> Option<J> {
    if get(lw, "found") != Some(&J::Bool(true)) || get_str(lw, "kind") != Some("store") { return None; }
    let no_lines = matches!(get_str(lw, "source_note"), Some(crate::source::NO_LINE | crate::source::REBUILT));
    let ok = |f: &J| if no_lines { is_own_frame(f) } else { is_own_line(f) };
    // Walking up from the store may pass only Rust's runtime and system libraries (a `memmove` under `push_str`). The first
    // other frame decides: the program's own line is the copy, a dependency's or anything else is not.
    let own = ok(lw);
    let hit = if own { Some(lw.clone()) } else {
        match get(lw, "frames") {
            Some(J::Arr(fs)) => fs.iter().find(|f| !is_runtime_frame(f)).filter(|f| ok(f)).cloned(),
            _ => None,
        }
    }?;
    let field = |k: &str| get(&hit, k).cloned().unwrap_or(J::Null);
    let mut copy = vec![("function", field("function")), ("file", field("file")), ("line", field("line")),
        ("thread", get(lw, "thread").cloned().unwrap_or(J::Null)), ("position", get(lw, "position").cloned().unwrap_or(J::Null))];
    copy.extend(["store", "line_shared"].into_iter().filter_map(|k| get(lw, k).filter(|_| own).map(|v| (k, v.clone()))));
    Some(J::Obj(copy))
}

/// Whether a type from the debug info is a string: `str`, `String`, or a box or `Cow` of `str`, behind any references, in an `Option` or not.
pub fn is_str_type(t: &str) -> bool {
    let bare = |mut t: &str| {
        t = t.trim();
        while let Some(r) = t.strip_prefix('&') { t = r.trim_start().strip_prefix("mut ").unwrap_or(r.trim_start()); }
        t.to_string()
    };
    let t = bare(t);
    let inner = ["Option<", "core::option::Option<"].iter().find_map(|p| t.strip_prefix(p)?.strip_suffix('>'));
    let t = match inner { Some(i) => bare(i), None => t };
    let t = t.as_str();
    matches!(t, "str" | "String" | "alloc::string::String")
        || ["Box<str", "alloc::boxed::Box<str", "Cow<str", "alloc::borrow::Cow<str"].iter().any(|p| t.starts_with(p))
}

/// The string in the panic message's `left:` or `right:` line (`key` includes the colon), when it is a quoted Rust
/// string as `Debug` prints it, or `Some` of one, unescaped. The last such line: a custom assert message comes before the real one and
/// may hold a `left:` line of its own.
pub fn quoted_value(message: &str, key: &str) -> Option<Vec<u8>> {
    let v = message.lines().rev().find_map(|l| l.trim().strip_prefix(key))?.trim();
    let v = v.strip_prefix("Some(").and_then(|v| v.strip_suffix(')')).unwrap_or(v);
    let inner = v.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        if c != '\\' { out.push(c); continue; }
        match it.next()? {
            'n' => out.push('\n'), 'r' => out.push('\r'), 't' => out.push('\t'), '0' => out.push('\0'),
            '"' => out.push('"'), '\'' => out.push('\''), '\\' => out.push('\\'),
            'u' => {
                if it.next()? != '{' { return None; }
                let hex: String = it.by_ref().take_while(|&c| c != '}').collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            _ => return None,
        }
    }
    Some(out.into_bytes())
}

/// Whether an address that nothing vouches for is left's: there is a message, it shows the two sides differently, and `holds` says that the bytes
/// there are exactly what it shows for left. Then they are not right's. It is asked only with the left side's text.
pub fn confirms_left(message: Option<&str>, holds: impl FnOnce(&str) -> bool) -> bool {
    let Some(message) = message else { return false };
    let right = message.lines().rev().find_map(|l| l.trim().strip_prefix("right:")).map(str::trim);
    match (shown_left(message), right) {
        (Some(left), Some(right)) if left != right => holds(left),
        _ => false,
    }
}

/// Whether the string `want` is held at `addr` as `&str` and `String` hold one, a pointer to these bytes followed by their count, among the first three
/// words there or in what one of those points at. A string that only begins as `want` does, as the other side of an assert may, has another count.
pub fn holds_string(read: &mut dyn FnMut(u64, usize) -> Vec<u8>, addr: u64, want: &[u8]) -> bool {
    let words = |bytes: Vec<u8>| -> Vec<u64> { bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().expect("8 bytes"))).collect() };
    let held = |read: &mut dyn FnMut(u64, usize) -> Vec<u8>, w: &[u64]| w.windows(2).any(|p| p[1] == want.len() as u64 && p[0] != 0 && read(p[0], want.len()) == want);
    if want.is_empty() { return false; }
    let first = words(read(addr, 32));
    if held(read, &first) { return true; }
    for &w in first.iter().take(3).filter(|&&w| w != 0) {
        let next = words(read(w, 32));
        if held(read, &next) { return true; }
    }
    false
}

/// Where a string's bytes `want` are, given its address `addr`: a word among the first three there that points at
/// memory holding exactly `want`, else the same of the three words each of those points at. `read(va, len)` is
/// the readable prefix. No field order is assumed.
pub fn find_string(read: &mut dyn FnMut(u64, usize) -> Vec<u8>, addr: u64, want: &[u8]) -> Option<u64> {
    let words = |bytes: &[u8]| -> Vec<u64> { bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().expect("8 bytes"))).collect() };
    let holds = |read: &mut dyn FnMut(u64, usize) -> Vec<u8>, p: u64| p != 0 && read(p, want.len()) == want;
    let first = words(&read(addr, 24));
    for &p in &first { if holds(read, p) { return Some(p); } }
    for w in first.into_iter().filter(|&w| w != 0) {
        for p in words(&read(w, 24)) { if holds(read, p) { return Some(p); } }
    }
    None
}

/// The index of the first byte at which `left` and `right` differ, or the shorter length when one is a prefix of the other.
pub fn first_difference(left: &[u8], right: &[u8]) -> usize {
    left.iter().zip(right).position(|(a, b)| a != b).unwrap_or(left.len().min(right.len()))
}

/// The index of the first frame of the program's own code.
pub fn own_frame(frames: &J) -> Option<usize> {
    let J::Arr(fs) = frames else { return None };
    fs.iter().position(is_own_frame)
}

/// `file:line` of a frame, when it has both.
pub fn frame_loc(frame: &J) -> Option<String> {
    Some(format!("{}:{}", get_str(frame, "file")?, get_u64(frame, "line")?))
}

/// Whether the line of `place` is that of an instruction in optimised code (`near` in the JSON), which can be a neighbouring statement's, or the call of a function that was
/// inlined.
pub fn is_near(place: &J) -> bool { get(place, "near") == Some(&J::Bool(true)) }

/// ` at FILE:LINE` of `place`, or ` near FILE:LINE` in optimised code (`is_near`).
pub fn at_or_near(place: &J) -> Option<String> { frame_loc(place).map(|at| format!(" {} {at}", if is_near(place) { "near" } else { "at" })) }

/// `function at file:line` (or what of it there is) of a frame.
pub fn frame_text(frame: &J) -> String {
    let f = get_str(frame, "function").map_or_else(|| "(unknown)".to_string(), str::to_string);
    match frame_loc(frame) { Some(l) => format!("{f} at {l}"), None => f }
}

/// The program's own frames after the first, at most `max`, as `function at file:line`.
pub fn callers(frames: &J, max: usize) -> Vec<String> {
    let J::Arr(fs) = frames else { return Vec::new() };
    // A `::{closure…}` frame of the previous kept frame's function is libtest's wrapper around it: left out.
    let mut kept: Vec<(String, String)> = Vec::new();
    for f in fs.iter().skip(1).filter(|f| is_own_frame(f)) {
        let name = get_str(f, "function").unwrap_or("").to_string();
        if kept.last().is_some_and(|(prev, _)| name.strip_prefix(prev.as_str()).is_some_and(|r| r.starts_with("::{"))) { continue; }
        kept.push((name, frame_text(f)));
    }
    kept.into_iter().take(max).map(|(_, t)| t).collect()
}

/// The little-endian bytes in a hex string (`last-write`'s `value_after`).
pub fn bytes_of_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// A primitive value's bytes, read as `rust_type`: signed for `i*`, a `char` as its character, a pointer in hex.
pub fn decode_value(bytes: &[u8], rust_type: &str) -> Option<String> {
    let t = rust_type.trim();
    let n = primitive_size(t)? as usize;
    if bytes.len() < n { return None; }
    let mut raw = [0u8; 8];
    raw[..n].copy_from_slice(&bytes[..n]);
    let u = u64::from_le_bytes(raw);
    // Sign-extend from the type's width.
    let signed = if n == 8 { u as i64 } else { ((u << (64 - 8 * n)) as i64) >> (64 - 8 * n) };
    Some(match t {
        "bool" => (u != 0).to_string(),
        "char" => char::from_u32(u as u32).map_or_else(|| format!("{u:#x}"), |c| format!("{c:?}")),
        "f32" => f32::from_bits(u as u32).to_string(),
        "f64" => f64::from_bits(u).to_string(),
        "i8" | "i16" | "i32" | "i64" | "isize" => signed.to_string(),
        "u8" | "u16" | "u32" | "u64" | "usize" => u.to_string(),
        _ => format!("{u:#x}"),
    })
}

/// What a panic message shows for the left side: the rest of its last `left:` line, since a custom message comes before the real one.
pub fn shown_left(message: &str) -> Option<&str> {
    message.lines().rev().find_map(|l| l.trim().strip_prefix("left:")).map(str::trim)
}

/// Both sides of a failing assert as its message prints them.
pub fn sides(message: &str) -> Option<(&str, &str)> {
    let (before, right) = message.rsplit_once("\nright:")?;
    let left = before.strip_prefix("left:").or_else(|| before.rsplit_once("\nleft:").map(|(_, left)| left))?;
    Some((left, right))
}

/// Whether `text`, a value as `Debug` prints it, has the number or the name `word` in it, by itself: 7 is not in 7.5, in -7 or in `x7`.
pub fn has_word(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    !word.is_empty() && text.match_indices(word).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + word.len()..]);
        let (mut back, mut on) = (before.chars().rev(), after.chars());
        let (last, next) = (back.next(), on.next());
        let inside = last.is_some_and(part) || next.is_some_and(part) || last == Some('-') || last == Some('.') && digit(back.next()) || next == Some('.') && digit(on.next());
        !inside
    })
}

/// Whether the value in `bytes`, of the Rust type `ty`, is the one `shown`, as `Debug` prints it. `None` for a type whose text does not give the
/// value back exactly, and for too few bytes to read one.
pub fn shows(bytes: &[u8], ty: &str, shown: &str) -> Option<bool> {
    let t = ty.trim();
    // A float's text is the shortest that reads back to its bits; of a NaN it gives no bits.
    let same_float = |a: u64, b: u64, both_nan: bool| both_nan || a == b;
    match t {
        "f32" => {
            let have = f32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
            Some(shown.parse::<f32>().is_ok_and(|s| same_float(u64::from(s.to_bits()), u64::from(have.to_bits()), s.is_nan() && have.is_nan())))
        }
        "f64" => {
            let have = f64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
            Some(shown.parse::<f64>().is_ok_and(|s| same_float(s.to_bits(), have.to_bits(), s.is_nan() && have.is_nan())))
        }
        // A bool is 0 or 1: another byte is not one, whatever it decodes to.
        "bool" if bytes.first().is_some_and(|&b| b > 1) => Some(false),
        "bool" | "char" | "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize" => Some(decode_value(bytes, t)? == shown),
        _ => None,
    }
}

/// The sentence that says how to get the lines of `program`, for a note of `source.rs` that says why there are none; `None` for another note.
pub fn missing_lines(program: &std::path::Path, note: &str) -> Option<String> {
    let name = program.file_name().unwrap_or(program.as_os_str()).to_string_lossy();
    match note {
        crate::source::NO_LINE => Some(if program.components().any(|c| c.as_os_str() == "release") {
            format!("{name} has no line information here: build it with debug = \"line-tables-only\" under [profile.release] in Cargo.toml, or set CARGO_PROFILE_RELEASE_DEBUG=line-tables-only for one run")
        } else {
            format!("{name} has no line information here: build it with -g")
        }),
        crate::source::REBUILT => Some(format!("{name} was rebuilt after this recording, so its lines are not known: record it again")),
        _ => None,
    }
}

/// The value on a panic message's `left:` line, when it is a decimal integer.
pub fn left_value(message: &str) -> Option<String> {
    let v = message.lines().find_map(|l| l.trim().strip_prefix("left:"))?.trim();
    let digits = v.strip_prefix('-').unwrap_or(v);
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then(|| v.to_string())
}

/// The decimal integer on a panic message's `right:` line: the last such line, since a custom message comes before the real one and may hold one of
/// its own.
pub fn right_value(message: &str) -> Option<crate::made::Num> {
    let v = message.lines().rev().find_map(|l| l.trim().strip_prefix("right:"))?.trim();
    let digits = v.strip_prefix('-').unwrap_or(v);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let abs = digits.parse().ok()?;
    Some(crate::made::Num { neg: v.starts_with('-') && abs != 0, abs })
}

/// The smallest of 1, 2, 4 and 8 bytes whose little-endian contents at the start of `bytes` equal the decimal integer
/// `value` (signed when it is negative, unsigned otherwise), with the Rust type of that width and signedness.
pub fn integer_size(value: &str, bytes: &[u8]) -> Option<(u64, &'static str)> {
    let neg = value.starts_with('-');
    let (signed, unsigned) = (value.parse::<i64>().ok(), value.parse::<u64>().ok());
    for (size, s_ty, u_ty) in [(1usize, "i8", "u8"), (2, "i16", "u16"), (4, "i32", "u32"), (8, "i64", "u64")] {
        if bytes.len() < size { break; }
        let mut raw = [0u8; 8];
        raw[..size].copy_from_slice(&bytes[..size]);
        let u = u64::from_le_bytes(raw);
        if neg {
            let sext = ((u << (64 - 8 * size)) as i64) >> (64 - 8 * size);
            if signed == Some(sext) { return Some((size as u64, s_ty)); }
        } else if unsigned == Some(u) {
            return Some((size as u64, u_ty));
        }
    }
    None
}

/// The type `T` of the `left: &T` parameter in lldb's `image lookup -v -a` output for an `assert_failed`
/// instantiation.
pub fn left_type(lldb_text: &str) -> Option<String> {
    lldb_text.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("Variable:")?;
        if !rest.contains("name = \"left\"") { return None; }
        let t = rest.split("type = \"").nth(1)?.split('"').next()?;
        Some(t.strip_prefix('&').unwrap_or(t).trim().to_string())
    })
}

/// The type of the left operand by the instantiation's own name, `core::panicking::assert_failed::<T, U>`, which takes `&T` and `&U`: for where the
/// debug info does not list it and the name has its types (v0 mangling).
pub fn left_type_of_name(name: &str) -> Option<String> {
    let args = name.strip_prefix("core::panicking::assert_failed::<")?.strip_suffix('>')?;
    let (mut depth, mut last) = (0i32, ' ');
    for (i, c) in args.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if last == '-' => {} // a function type's arrow
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => return Some(args[..i].trim().to_string()),
            _ => {}
        }
        last = c;
    }
    None
}

/// The panic messages libtest printed, one block per `panicked at` line, in order: that line's `file:line` and its
/// text after the location, and the lines that follow it up to a blank line or the next block.
///
/// M65: an `assert_eq!`/`assert_ne!` failure (its first line starts with "assertion `left == right` failed" or
/// "assertion `left != right` failed") is not ended by a blank line until it has seen its `right:` line, because its
/// custom message may hold blank lines of its own (an HTTP response's header/body separator) ahead of the `left:` and
/// `right:` lines the chase reads. The blank lines inside such a message are kept, so the message is the program's.
/// It still ends at `note:`, `stack backtrace`, the next `panicked at`, and a libtest section line (`---- name stdout
/// ----`), and the blank lines left at its end are dropped. Every other message ends at its first blank line.
pub fn panic_blocks(text: &str) -> Vec<(String, String)> {
    /// The location, the message lines so far, and whether an assertion's `right:` line is still to come.
    type Block<'a> = (String, Vec<&'a str>, bool);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut cur: Option<Block> = None;
    let flush = |out: &mut Vec<(String, String)>, mut c: Block| {
        while c.1.last() == Some(&"") { c.1.pop(); }
        out.push((c.0, c.1.join("\n")));
    };
    for l in text.lines() {
        if let Some(i) = l.find("panicked at ") {
            if let Some(c) = cur.take() { flush(&mut out, c); }
            // `<file>:<line>:<col>:` after the marker.
            let mut parts = l[i + "panicked at ".len()..].trim().trim_end_matches(':').rsplitn(3, ':');
            let (_col, line, file) = (parts.next(), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            cur = Some((format!("{file}:{line}"), Vec::new(), false));
        } else if let Some(c) = cur.as_mut() {
            let t = l.trim();
            let ends = l.starts_with("note:") || l.starts_with("stack backtrace") || (t.is_empty() && !c.2) || (c.2 && l.starts_with("---- "));
            if ends { flush(&mut out, cur.take().expect("some")); continue; }
            if c.1.is_empty() {
                c.2 = t.starts_with("assertion `left == right` failed") || t.starts_with("assertion `left != right` failed");
            } else if c.2 && t.starts_with("right:") {
                c.2 = false;
            }
            c.1.push(t);
        }
    }
    if let Some(c) = cur { flush(&mut out, c); }
    out
}

/// The messages alone, in order.
#[cfg(test)]
pub fn panic_messages(text: &str) -> Vec<String> { panic_blocks(text).into_iter().map(|b| b.1).collect() }

/// For each panic's own frame (`file:line`, `None` when it has none), the message block whose `panicked at` names
/// that file and line: libtest prints failures in completion order, so the order of the recording says nothing.
/// A block serves one panic; a panic with no match gets none, never another test's message.
pub fn pair_messages(blocks: &[(String, String)], frames: &[Option<(String, u64)>]) -> Vec<Option<String>> {
    let mut used = vec![false; blocks.len()];
    frames.iter().map(|f| {
        let (file, line) = f.as_ref()?;
        let at = blocks.iter().enumerate().position(|(i, (loc, _))| {
            if used[i] { return false; }
            let Some((bf, bl)) = loc.rsplit_once(':') else { return false };
            let (bf, file) = (bf.trim_start_matches("./"), file.trim_start_matches("./"));
            bl.parse::<u64>() == Ok(*line) && !bf.is_empty() && (file.ends_with(bf) || bf.ends_with(file))
        })?;
        used[at] = true;
        Some(blocks[at].1.clone())
    }).collect()
}

/// One instruction of a replayed window: where it ran, its word, the general registers before it (`x[0..=30]`, `x[31]`
/// the stack pointer) and the condition flags before it.
#[derive(Clone, Debug)]
pub struct Step {
    pub pc: u64,
    pub word: u32,
    pub x: [u64; 32],
    /// N, Z, C and V before it, as bits 3 to 0 (they are cpsr bits 31 to 28).
    pub nzcv: u8,
}

/// Where a backwards walk over a window ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Walk {
    /// The value was read from memory at `addr` by the instruction at window index `at`.
    Mem { addr: u64, at: usize },
    /// The instruction at window index `at` computed it.
    Computed { at: usize },
    /// The instruction at window index `at` took it out of a register that held more, and nothing says whether that was one number, which it cut, or several.
    Unclear { at: usize },
    /// The window began first.
    Before,
}

/// The register, and byte within it, that holds the value being followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loc { pub reg: Reg, pub off: u64 }

/// Where the value being followed lay just before a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot { Mem(u64), Reg(Loc) }

/// The registers of a load or store with the byte offset of each from the first one's address.
pub(crate) fn laid_out(regs: &[(Reg, u8)]) -> Vec<(Reg, u64, u64)> {
    let mut at = 0;
    regs.iter().map(|&(r, b)| { let o = at; at += u64::from(b); (r, o, u64::from(b)) }).collect()
}

/// Whether the instruction is integer data processing (immediate or register) whose `Rd` field is `r`: it computes
/// the register even when the result equals the old value (`adds x8, x8, #0`). A conditional compare's low bits are
/// flags, not a register. A SIMD&FP or system instruction that fills a general register counts too: a float
/// converted to an integer, a vector lane moved out (`fcvtzs`, `umov`, `fmov x0, v1.d[1]`), a system register read.
pub(crate) fn computes_x(word: u32, r: u8) -> bool {
    let dp = (word >> 25) & 0xe == 0x8 || (word >> 25) & 7 == 5;
    let ccmp = word & 0x3fe0_0000 == 0x3a40_0000; // ccmn and ccmp, both forms
    // Scalar float to or from integer: opcodes 000, 001, 100 and 101 convert to an integer and 110 moves to one;
    // 010, 011 and 111 fill a SIMD&FP register instead. `umov` and `smov` copy a lane; `mrs` reads a system register.
    let from_fp = word & 0x7f20_fc00 == 0x1e20_0000 && matches!((word >> 16) & 7, 0 | 1 | 4 | 5 | 6);
    let from_lane = word & 0xbfe0_fc00 == 0x0e00_3c00 || word & 0xbfe0_fc00 == 0x0e00_2c00;
    let mrs = word & 0xfff0_0000 == 0xd530_0000;
    (dp && !ccmp || from_fp || from_lane || mrs) && word & 31 == u32::from(r)
}

/// Whether an instruction retrace does not decode writes general register `r` as a load, or reports a status in it:
/// exclusive loads (single and pair), `ldlar`, a status from an exclusive store, `cas` and `casp` (which put the old
/// value in `Rs`, and in the register after it for a pair), atomics and `swp`, literal loads, pointer-authenticated
/// loads (`ldraa`), unprivileged loads (`ldtr`) and `ldapur`.
pub(crate) fn loads_x(word: u32, r: u8) -> bool {
    let (rt, rs) = (word & 31, (word >> 16) & 31);
    let r = u32::from(r);
    if word & 0x3f00_0000 == 0x0800_0000 {
        let (o2, o1, load) = ((word >> 23) & 1, (word >> 21) & 1, (word >> 22) & 1 == 1);
        // `cas` and `casp` have the acquire flag where a load has its bit: they only read `Rt`, and write `Rs`.
        if o1 == 1 && o2 == 1 { return rs == r; }
        if o1 == 1 && word >> 31 == 0 { return rs == r || rs + 1 == r; }
        // What is left is `ldxr` and `ldar` with one register, `ldxp` and `ldaxp` with `Rt` and `Rt2`, and the stores,
        // which write a status to `Rs` when they are exclusive (it is the unused 31 otherwise).
        return rs == r || (load && (rt == r || (o1 == 1 && (word >> 10) & 31 == r)));
    }
    if word & 0x3f20_0c00 == 0x3820_0000 { return rt == r; }
    // `ldraa` and `ldrab` (their writeback form also changes the base, which the value check of a trace sees); `ldtr`
    // and `ldapur`, whose opc field is 0 for the stores `sttr` and `stlur`.
    if word & 0xff20_0400 == 0xf820_0400 { return rt == r; }
    if (word & 0x3f20_0c00 == 0x3800_0800 || word & 0x3f20_0c00 == 0x1900_0000) && (word >> 22) & 3 != 0 { return rt == r; }
    word & 0x3b00_0000 == 0x1800_0000 && (word >> 26) & 1 == 0 && rt == r
}

/// Follow the `size` bytes at `a0`, which the store at window index `s` wrote, backwards through registers, spills,
/// copies and moves to the memory they were read from, or to the instruction that computed them. The window's
/// instructions all ran on one thread, in order.
///
/// A number that a step widened is whole in fewer bytes before it, and is followed in those: the answer comes with how many bytes there are where it ends.
///
/// `spots` gets where it followed the value through, last first, each with the step before which it lay there and in how many bytes: the memory that a load
/// read, a register that a move copied, and the register that the instruction which computed it left it in. The memory that the walk ends at, which nothing in
/// the window wrote, is not among them.
///
/// `plain`: the number has no sign. Ones above it in a register, or above a part of it that has its highest bit set, were another number then.
pub fn walk_from(steps: &[Step], s: usize, a0: u64, (mut size, mut plain): (u64, bool), spots: &mut Vec<(usize, Spot, u64)>) -> Result<(Walk, u64), String> {
    let Insn::Store { regs, .. } = decode(steps[s].word) else { return Err("the write is not a store retrace decodes".into()) };
    let ea = effective_address(&decode(steps[s].word), &steps[s].x).ok_or("a store's address could not be formed")?;
    let mut loc = None;
    for (r, o, b) in laid_out(&regs) {
        if ea + o <= a0 && a0 + size <= ea + o + b { loc = Some((Loc { reg: r, off: a0 - (ea + o) }, b)); }
    }
    let Some((mut loc, bytes)) = loc else { return Err("the store does not cover the value".into()) };
    if loc.reg == Reg::X(31) { return Ok((Walk::Computed { at: s }, size)); } // the zero register
    // The first earlier store to memory that is not a local slot of the storing function (a spill): where the value
    // was written, if what follows it turns out to be computed rather than copied again.
    let mut first: Option<(u64, usize, u64)> = None;
    let end = |first: Option<(u64, usize, u64)>, w: Walk, size: u64| match first { Some((addr, at, size)) => (Walk::Mem { addr, at }, size), None => (w, size) };
    let ended = |spots: &mut Vec<(usize, Spot, u64)>, first, (loc, size, plain): (Loc, u64, bool), at: usize, how: Moved| {
        spots.push((at + 1, Spot::Reg(loc), size));
        // What it computed was another number, where a later step took these bytes of it.
        let unclear = how == Moved::Unclear || how == Moved::Computed && cut_later(steps, at + 1, loc, size, plain);
        Ok(end(first, if unclear { Walk::Unclear { at } } else { Walk::Computed { at } }, size))
    };
    let computed = |spots: &mut Vec<(usize, Spot, u64)>, first, of: (Loc, u64, bool), at: usize| ended(spots, first, of, at, Moved::Computed);
    if cut_in_memory(steps, s, loc, (size, bytes), plain) { return ended(spots, first, (loc, size, plain), s, Moved::Unclear); }
    let mut i = s;
    while i > 0 {
        i -= 1;
        let insn = decode(steps[i].word);
        match &insn {
            Insn::Load { regs, base, .. } => {
                if let Some(&(_, o, b)) = laid_out(regs).iter().find(|(r, _, _)| *r == loc.reg && *r != Reg::X(31)) {
                    let filled = b.saturating_sub(loc.off);
                    if !widened(steps, i, loc, filled, size) { return computed(spots, first, (loc, size, plain), i); }
                    plain |= zeros_above(steps, i, loc, filled, size);
                    size = size.min(filled);
                    let ea = effective_address(&insn, &steps[i].x).ok_or("a load's address could not be formed")?;
                    let a = ea + o + loc.off;
                    // The latest earlier store to those bytes: a spill or a copy, followed; a partial one, stopped at.
                    let mut found = None;
                    'back: for j in (0..i).rev() {
                        let prior = decode(steps[j].word);
                        // A word that may write memory without decoding as a store (an atomic, `stxr`,
                        // `st1`, `dc zva`) may have changed these bytes: stop, and let `last-write` decide.
                        let w = steps[j].word;
                        if matches!(prior, Insn::Other) && ((w >> 25) & 5 == 4 || w & 0xffff_ffe0 == 0xd50b_7420) {
                            return Ok((Walk::Mem { addr: a, at: i }, size));
                        }
                        let Insn::Store { regs: sr, .. } = &prior else { continue };
                        let Some(sea) = effective_address(&prior, &steps[j].x) else { continue };
                        for (r, so, sb) in laid_out(sr) {
                            let (lo, hi) = (sea + so, sea + so + sb);
                            if hi <= a || lo >= a + size { continue; }
                            if lo <= a && a + size <= hi { found = Some((j, Loc { reg: r, off: a - lo }, sb)); }
                            break 'back;
                        }
                    }
                    match found {
                        Some((j, l, bytes)) => {
                            let st = &steps[j];
                            let sea = effective_address(&decode(st.word), &st.x).unwrap_or(0);
                            // A pre-indexed push (`stp x20, x19, [sp, #-32]!`) writes below the sp it started with.
                            let sp = match decode(st.word) {
                                Insn::Store { base: 31, .. } if writes_back(&decode(st.word)) => st.x[31].min(sea),
                                _ => st.x[31],
                            };
                            let fp = st.x[29];
                            let local = sp <= sea && fp >= sp && sea < fp.saturating_add(16);
                            if first.is_none() && !local { first = Some((a, i, size)); }
                            spots.push((i, Spot::Mem(a), size));
                            if l.reg == Reg::X(31) { return Ok(end(first, Walk::Computed { at: j }, size)); }
                            if cut_in_memory(steps, j, l, (size, bytes), plain) { return ended(spots, first, (l, size, plain), j, Moved::Unclear); }
                            (i, loc) = (j, l);
                        }
                        None => return Ok((Walk::Mem { addr: a, at: i }, size)),
                    }
                    continue;
                }
                if writes_back(&insn) && loc.reg == Reg::X(*base) { return computed(spots, first, (loc, size, plain), i); }
            }
            Insn::Store { base, .. } => {
                if writes_back(&insn) && loc.reg == Reg::X(*base) { return computed(spots, first, (loc, size, plain), i); }
            }
            Insn::Mov { .. } | Insn::Other => {
                let wrote = match (&insn, loc.reg) {
                    (Insn::Mov { rd, .. }, reg) => *rd == reg,
                    (_, Reg::X(r)) => computes_x(steps[i].word, r) || written_otherwise(steps, i, r),
                    (_, Reg::V(r)) => written_v(steps[i].word, r) & span(loc.off, loc.off + size) != 0,
                };
                if !wrote { continue; }
                match moved(steps, i, loc, size, plain) {
                    Moved::From(from, whole) => {
                        plain |= zeros_above(steps, i, loc, whole, size);
                        (loc, size) = (from, whole);
                    }
                    how => return ended(spots, first, (loc, size, plain), i, how),
                }
                spots.push((i, Spot::Reg(loc), size));
            }
        }
    }
    Ok(end(first, Walk::Before, size))
}

/// The same for a number that can have a sign.
#[cfg(test)]
fn walk(steps: &[Step], s: usize, a0: u64, size: u64, spots: &mut Vec<(usize, Spot, u64)>) -> Result<(Walk, u64), String> { walk_from(steps, s, a0, (size, false), spots) }

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(steps: &[Step], s: usize, a0: u64, size: u64) -> Result<Walk, String> { super::walk(steps, s, a0, size, &mut Vec::new()).map(|(w, _)| w) }

    /// What is not followed wrote the register though it wrote what was there.
    #[test]
    fn a_register_that_was_written_with_what_it_held_is_no_copy_of_that() {
        // ldr x9, [x2]; the word; str x9, [x1]
        let end = |word: u32| {
            let w = [0xf940_0049, word, 0xf900_0029].map(|word| { let mut x = [0u64; 32]; (x[1], x[2], x[9]) = (0x9000, 0xa000, 7); Step { pc: 0x4000, word, x, nzcv: 0 } });
            walk(&w, 2, 0x9000, 8)
        };
        assert_eq!(end(0xd503_201f), Ok(Walk::Mem { addr: 0xa000, at: 0 }));
        for (word, name) in [(0x9e58_c029u32, "fcvtzs x9, d1, #16"), (0x9e78_0029, "fcvtzs x9, d1"), (0xc85f_7c69, "ldxr x9, [x3]")] {
            assert_eq!(end(word), Ok(Walk::Computed { at: 1 }), "{name}");
        }
    }

    #[test]
    fn a_float_zero_was_made_by_the_zero_register_and_not_by_the_last_move_of_the_stack() {
        // sub sp, sp, #32; fmov d0, xzr; str d0, [x1]
        let step = |word, sp| { let mut x = [0u64; 32]; (x[1], x[31]) = (0x9000, sp); Step { pc: 0x4000, word, x, nzcv: 0 } };
        let w = [step(0xd100_83ff, 0x2_0020), step(0x9e67_03e0, 0x2_0000), step(0xfd00_0020, 0x2_0000)];
        assert_eq!(walk(&w, 2, 0x9000, 8), Ok(Walk::Computed { at: 1 }));
    }

    #[test]
    fn a_quoted_value_is_unescaped_and_a_number_is_not_a_string() {
        let m = "assertion failed\nleft: \"a\\\"b\\n\\u{e9}\"\nright: 7";
        assert_eq!(quoted_value(m, "left:"), Some("a\"b\n\u{e9}".as_bytes().to_vec()));
        assert_eq!(quoted_value(m, "right:"), None);
    }

    #[test]
    fn a_custom_message_holding_a_left_line_does_not_hide_the_real_one() {
        let m = "assertion `left == right` failed: the custom text\nleft: \"decoy\"\nmore text\n  left: \"real\"\n right: \"rea1\"";
        assert_eq!(quoted_value(m, "left:"), Some(b"real".to_vec()));
        assert_eq!(quoted_value(m, "right:"), Some(b"rea1".to_vec()));
    }

    fn frame_at(function: &str, file: Option<&str>, line: u64, library: Option<&str>) -> J {
        let s = |v: Option<&str>| v.map_or(J::Null, |v| J::Str(v.to_string()));
        J::Obj(vec![("function", J::Str(function.into())), ("file", s(file)), ("line", if file.is_some() { J::UInt(line) } else { J::Null }), ("library", s(library))])
    }
    fn store(frames: Vec<J>) -> J {
        J::Obj(vec![("found", J::Bool(true)), ("kind", J::Str("store".into())), ("function", J::Str("_platform_memmove".into())),
            ("file", J::Null), ("library", J::Str("libsystem_platform.dylib".into())), ("thread", J::UInt(1)), ("position", J::Arr(vec![J::UInt(3), J::UInt(4)])), ("frames", J::Arr(frames))])
    }

    #[test]
    fn a_copy_is_the_programs_only_when_the_runtime_alone_lies_between() {
        let own = frame_at("app::join", Some("/w/app/src/main.rs"), 72, None);
        let memmove = frame_at("_platform_memmove", None, 0, Some("libsystem_platform.dylib"));
        let push = frame_at("alloc::string::String::push_str", Some("/rustc/x/library/alloc/src/string.rs"), 1, None);
        let dep = frame_at("hyper::proto::h1::encode", Some("/home/u/.cargo/registry/src/x/hyper-1.0/src/e.rs"), 9, None);
        let c = own_copy(&store(vec![memmove.clone(), push.clone(), own.clone()])).expect("runtime frames are skipped");
        assert_eq!(get_u64(&c, "line"), Some(72));
        assert!(own_copy(&store(vec![memmove, dep, own])).is_none(), "a dependency's frame in between: nothing listed");
        // What a store says of its line goes with that line, and not with the line of the function that called a `memmove`.
        let wide = |function: J| match store(vec![frame_at("app::join", Some("/w/app/src/main.rs"), 72, None)]) {
            J::Obj(v) => J::Obj(v.into_iter().map(|(k, x)| if k == "function" { (k, function.clone()) } else { (k, x) }).chain([("store", J::Obj(vec![("size", J::UInt(8))])), ("line_shared", J::Bool(true))]).collect()),
            _ => unreachable!(),
        };
        assert!(get(&own_copy(&wide(J::Str("_platform_memmove".into()))).unwrap(), "store").is_none());
        let J::Obj(v) = wide(J::Str("app::join".into())) else { unreachable!() };
        let own = J::Obj(v.into_iter().map(|(k, x)| match k { "file" => (k, J::Str("/w/app/src/main.rs".into())), "library" => (k, J::Null), _ => (k, x) }).chain([("line", J::UInt(70))]).collect());
        let c = own_copy(&own).unwrap();
        assert_eq!((get_u64(&c, "line"), get(&c, "line_shared")), (Some(70), Some(&J::Bool(true))));
    }

    #[test]
    fn equal_strings_and_a_true_prefix_differ_at_the_shorter_length() {
        assert_eq!(first_difference(b"same", b"same"), 4);
        assert_eq!(first_difference(b"sa", b"same"), 2);
        assert_eq!(first_difference(b"", b""), 0);
    }

    #[test]
    fn a_string_is_found_by_its_bytes_whatever_the_field_order() {
        let mem = |va: u64, len: usize| -> Vec<u8> {
            // 0x100: (cap, ptr 0x200, len); 0x300: a pointer to 0x100's kind of triple at 0x100; 0x200: "hello"
            let mut m = vec![0u8; 0x400];
            m[0x100..0x108].copy_from_slice(&5u64.to_le_bytes());
            m[0x108..0x110].copy_from_slice(&0x200u64.to_le_bytes());
            m[0x110..0x118].copy_from_slice(&5u64.to_le_bytes());
            m[0x200..0x205].copy_from_slice(b"hello");
            m[0x300..0x308].copy_from_slice(&0x100u64.to_le_bytes());
            let va = va as usize;
            m[va.min(0x400)..(va + len).min(0x400)].to_vec()
        };
        assert_eq!(find_string(&mut { mem }, 0x100, b"hello"), Some(0x200));
        assert_eq!(find_string(&mut { mem }, 0x300, b"hello"), Some(0x200), "one level of indirection");
        assert_eq!(find_string(&mut { mem }, 0x100, b"world"), None);
        assert_eq!(first_difference(b"abcX", b"abcxyz"), 3);
        assert_eq!(first_difference(b"ab", b"abc"), 2);
        assert!(is_str_type("&&str") && is_str_type("alloc::string::String") && !is_str_type("&[u8]"));
    }

    fn frame(function: &str, library: Option<&str>) -> J {
        let mut v = vec![("function", J::Str(function.into())), ("file", J::Str("src/lib.rs".into())), ("line", J::UInt(7))];
        if let Some(l) = library { v.push(("library", J::Str(l.into()))); }
        J::Obj(v)
    }

    #[test]
    fn sizes() {
        assert_eq!(primitive_size("i64"), Some(8));
        assert_eq!(primitive_size("&i64"), Some(8));
        assert_eq!(primitive_size("*const u8"), Some(8));
        assert_eq!(primitive_size("u8"), Some(1));
        assert_eq!(primitive_size("bool"), Some(1));
        assert_eq!(primitive_size("i16"), Some(2));
        assert_eq!(primitive_size("char"), Some(4));
        assert_eq!(primitive_size("f32"), Some(4));
        assert_eq!(primitive_size("usize"), Some(8));
        assert_eq!(primitive_size("alloc::string::String"), None);
        assert_eq!(primitive_size("(i32, i32)"), None);
        for fat in ["&str", "&mut str", "&[u8]", "&mut [i32]", "&dyn core::fmt::Debug", "*const [u8]", "*const str", "*mut dyn Foo"] {
            assert_eq!(primitive_size(fat), None, "{fat} is a fat pointer");
        }
        assert_eq!(primitive_size("&[u8; 4]"), Some(8));
        assert_eq!(primitive_size("&[[u8; 4]]"), None);
        assert_eq!(primitive_size("*const [[u8; 4]]"), None);
        assert_eq!(primitive_size("&[[u8; 4]; 2]"), Some(8));
        assert_eq!(primitive_size("&mut i64"), Some(8));
    }

    #[test]
    fn own_frame_skips_the_runtime() {
        let frames = J::Arr(vec![
            frame("__rustc::rust_panic", None),
            frame("rust_panic", None),
            frame("std::panicking::rust_panic_without_hook", None),
            frame("core::panicking::assert_failed_inner", None),
            frame("core::panicking::assert_failed::<i64, i64>", None),
            frame("ledger::tests::settling_four_hundred_leaves_the_rest", None),
            frame("ledger::tests::settling_four_hundred_leaves_the_rest::{{closure}}", None),
            frame("core::ops::function::FnOnce::call_once", None),
            frame("test::run_test", None),
        ]);
        assert_eq!(own_frame(&frames), Some(5));
        assert_eq!(own_frame(&J::Arr(vec![frame("_main", None)])), Some(0));
        assert_eq!(own_frame(&J::Arr(vec![frame("_start", Some("dyld"))])), None);
        assert_eq!(callers(&frames, 3), vec![
            "ledger::tests::settling_four_hundred_leaves_the_rest at src/lib.rs:7".to_string()]);
    }

    #[test]
    fn values_read_as_their_type() {
        let b = (-20i64).to_le_bytes();
        assert_eq!(decode_value(&b, "i64").as_deref(), Some("-20"));
        assert_eq!(decode_value(&[0xff], "i8").as_deref(), Some("-1"));
        assert_eq!(decode_value(&[0xff], "u8").as_deref(), Some("255"));
        assert_eq!(decode_value(&[1], "bool").as_deref(), Some("true"));
        assert_eq!(decode_value(&[0, 0, 0x80, 0x3f], "f32").as_deref(), Some("1"));
        assert_eq!(decode_value(&[1, 2], "u64"), None);
        assert_eq!(bytes_of_hex("ecffffffffffffff"), Some(vec![0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]));
        assert_eq!(bytes_of_hex("abc"), None);
    }

    #[test]
    fn lldb_left_type() {
        let t = "     Variable: id = {0x1}, name = \"kind\", type = \"AssertKind\"\n     Variable: id = {0x2}, name = \"left\", type = \"&i64\", valid ranges = <block>\n";
        assert_eq!(left_type(t).as_deref(), Some("i64"));
        assert_eq!(left_type("nothing"), None);
    }

    #[test]
    fn messages() {
        let t = "thread 'a' (1) panicked at src/lib.rs:63:9:\nassertion `left == right` failed\n  left: 99\n right: 100\nnote: run with RUST_BACKTRACE\n";
        assert_eq!(panic_messages(t), vec!["assertion `left == right` failed\nleft: 99\nright: 100".to_string()]);
    }

    #[test]
    fn messages_pair_by_location_not_by_index() {
        // libtest printed b's failure before a's; the recording has a's panic first.
        let t = "thread 'b' panicked at /w/src/lib.rs:30:9:\nmsg b\n\nthread 'a' panicked at /w/src/lib.rs:20:9:\nmsg a\n\n";
        let b = panic_blocks(t);
        assert_eq!(b[0].0, "/w/src/lib.rs:30");
        let frames = vec![Some(("/w/src/lib.rs".to_string(), 20)), Some(("/w/src/lib.rs".to_string(), 30)), Some(("/w/src/lib.rs".to_string(), 99)), None];
        assert_eq!(pair_messages(&b, &frames), vec![Some("msg a".to_string()), Some("msg b".to_string()), None, None]);
        // A relative location in the message still matches an absolute frame file.
        let b = panic_blocks("thread 'a' panicked at src/lib.rs:20:9:\nmsg a\n");
        assert_eq!(pair_messages(&b, &[Some(("/w/src/lib.rs".to_string(), 20))]), vec![Some("msg a".to_string())]);
    }

    /// An `assert_eq!`'s custom message that holds a blank line (an HTTP response's header/body separator, printed with
    /// real CRLFs) keeps its `left:` and `right:` lines: the block runs to the `right:` line, the blank line stays.
    #[test]
    fn an_assertion_message_with_a_blank_line_keeps_its_left_and_right() {
        let t = "\n---- tests::a stdout ----\nthread 'tests::a' (1) panicked at src/lib.rs:63:9:\n\
            assertion `left == right` failed: the response: HTTP/1.1 200 OK\r\nx: y\r\n\r\n3\n  left: \"3\"\n right: \"2\"\n\
            note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n";
        let b = panic_blocks(t);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].0, "src/lib.rs:63");
        assert_eq!(b[0].1, "assertion `left == right` failed: the response: HTTP/1.1 200 OK\nx: y\n\n3\nleft: \"3\"\nright: \"2\"");
        assert_eq!(quoted_value(&b[0].1, "left:"), Some(b"3".to_vec()));
        assert_eq!(quoted_value(&b[0].1, "right:"), Some(b"2".to_vec()));
        // `assert_ne!` is the same.
        let t = "thread 'm' panicked at src/lib.rs:5:9:\nassertion `left != right` failed: two\n\nlines\n  left: \"3\"\n right: \"3\"\nnote: x\n";
        assert_eq!(panic_messages(t), vec!["assertion `left != right` failed: two\n\nlines\nleft: \"3\"\nright: \"3\"".to_string()]);
    }

    /// The next section is its own block, and a block whose `right:` line never came (a cut-off tail) ends at the next
    /// libtest section or `panicked at` instead of running over it. (That a blank line after a complete block ends it is
    /// pinned by `an_assertion_block_ends_at_the_blank_line_after_its_right`: the section line here would end it anyway.)
    #[test]
    fn an_assertion_block_does_not_swallow_the_next_one() {
        let first = "thread 'a' panicked at src/lib.rs:63:9:\nassertion `left == right` failed: r: HTTP/1.1 200 OK\r\n\r\n3\n  left: \"3\"\n right: \"2\"\n";
        let t = format!("{first}\n---- other stdout ----\nthread 'other' panicked at src/lib.rs:70:9:\nmsg other\n\n");
        let b = panic_blocks(&t);
        assert_eq!(b.len(), 2, "{b:?}");
        assert!(b[0].1.ends_with("right: \"2\""), "{b:?}");
        assert_eq!((b[1].0.as_str(), b[1].1.as_str()), ("src/lib.rs:70", "msg other"));
        // No `right:` line: the section line ends it, and the blank lines before it are not part of the message.
        let cut = "thread 'a' panicked at src/lib.rs:63:9:\nassertion `left == right` failed: r: HTTP/1.1 200 OK\r\n\r\n3\n  left: \"3\"\n\n\n---- other stdout ----\nthread 'other' panicked at src/lib.rs:70:9:\nmsg other\n";
        let b = panic_blocks(cut);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(b[0].1, "assertion `left == right` failed: r: HTTP/1.1 200 OK\n\n3\nleft: \"3\"");
        assert_eq!(b[1].1, "msg other");
        // And at the next `panicked at` with no section line between.
        let b = panic_blocks("thread 'a' panicked at src/lib.rs:1:1:\nassertion `left == right` failed: m\n\nx\nthread 'b' panicked at src/lib.rs:2:1:\nmsg b\n");
        assert_eq!(b.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["src/lib.rs:1", "src/lib.rs:2"]);
        assert_eq!(b[0].1, "assertion `left == right` failed: m\n\nx");
    }

    /// Once its `right:` line is seen, an assertion block is an ordinary one: the blank line after it ends it, and
    /// libtest's closing section (`failures:`, the test names, `test result:`), which no `panicked at`, `note:` or `---- `
    /// line precedes for the last failing test, is not part of the message.
    #[test]
    fn an_assertion_block_ends_at_the_blank_line_after_its_right() {
        let t = "\nfailures:\n\n---- tests::a stdout ----\nthread 'tests::a' (1) panicked at src/lib.rs:63:9:\n\
            assertion `left == right` failed: the response: HTTP/1.1 200 OK\r\n\r\n3\n  left: \"3\"\n right: \"2\"\n\
            \n\nfailures:\n    tests::a\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let b = panic_blocks(t);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].1, "assertion `left == right` failed: the response: HTTP/1.1 200 OK\n\n3\nleft: \"3\"\nright: \"2\"");
        assert!(!b[0].1.contains("failures:") && !b[0].1.contains("test result"), "{b:?}");
    }

    /// Any other panic message still ends at the first blank line, whatever follows.
    #[test]
    fn a_plain_panic_message_still_ends_at_a_blank_line() {
        let t = "thread 'a' panicked at src/lib.rs:9:9:\nboom: HTTP/1.1 200 OK\n\nleft: \"3\"\n right: \"2\"\n";
        assert_eq!(panic_messages(t), vec!["boom: HTTP/1.1 200 OK".to_string()]);
        // An assertion with no message of its own, and an `assert!`, are not held open either.
        let t = "thread 'a' panicked at src/lib.rs:9:9:\nassertion failed: x == 1\n\n---- b stdout ----\n";
        assert_eq!(panic_messages(t), vec!["assertion failed: x == 1".to_string()]);
    }

    fn steps(words: &[u32], set: impl Fn(usize, &mut [u64; 32])) -> Vec<Step> {
        words.iter().enumerate().map(|(i, &w)| {
            let mut x = [0u64; 32];
            x[8] = 0x9000; x[1] = 0x5000; x[0] = 0x7000; x[29] = 0x1_0000; x[31] = 0x2_0000;
            set(i, &mut x);
            Step { pc: 0x4000 + 4 * i as u64, word: w, x, nzcv: 0 }
        }).collect()
    }

    #[test]
    fn right_value_is_the_number_on_the_last_right_line() {
        let num = |neg, abs| Some(crate::made::Num { neg, abs });
        assert_eq!(right_value("assertion `left == right` failed: the total\n  left: 99\n right: 100"), num(false, 100));
        assert_eq!(right_value("a message with a line\n right: 7\n  left: 1\n right: -12"), num(true, 12), "the assert's own is the last");
        assert_eq!(right_value(" right: 18446744073709551615"), num(false, u64::MAX));
        for not in [" right: 18446744073709551616", " right: \"100\"", " right: 1.5", " right: -", " right:", " right: 5 apples", "  left: 100", ""] { assert_eq!(right_value(not), None, "{not:?}"); }
        assert_eq!(right_value(" right: -0"), num(false, 0), "0 is never negative");
        // The last line decides, and is not passed over for an earlier one
        assert_eq!(right_value(" right: 7\n right: x"), None);
    }

    #[test]
    fn walk_follows_a_load_through_spills_and_moves() {
        // ldr x0, [x8, #24]; str x0, [sp, #8]
        let w = steps(&[0xf9400d00, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 1, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x9000 + 24, at: 0 }));
        // ldr x0, [x8, #24]; str x0, [sp, #8]; ldr x1, [sp, #8]; stur x1, [x29, #-16]
        let w = steps(&[0xf9400d00, 0xf90007e0, 0xf94007e1, 0xf81f03a1], |_, _| {});
        assert_eq!(walk(&w, 3, 0x1_0000 - 16, 8), Ok(Walk::Mem { addr: 0x9000 + 24, at: 0 }));
        // ldr x9, [x8, #24]; mov x0, x9; str x0, [sp, #8]
        let w = steps(&[0xf9400d09, 0xaa0903e0, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 2, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x9000 + 24, at: 0 }));
    }

    #[test]
    fn walk_spots_are_where_the_value_was_followed_through() {
        // ldrb w3, [x8]; strb w3, [sp, #8]; ldrb w4, [sp, #8]; strb w4, [x1]; ldrb w5, [x1]; strb w5, [x0]
        let w = steps(&[0x3940_0103, 0x3900_23e3, 0x3940_23e4, 0x3900_0024, 0x3940_0025, 0x3900_0005], |_, _| {});
        let mut spots = Vec::new();
        assert_eq!(super::walk(&w, 5, 0x7000, 1, &mut spots), Ok((Walk::Mem { addr: 0x9000, at: 0 }, 1)));
        assert_eq!(spots, [(4, Spot::Mem(0x5000), 1), (2, Spot::Mem(0x2_0008), 1)], "each the step that read it and the address, last first; not what nothing in the window wrote");
        // add x9, x9, #1; mov x3, x9; fmov d1, x3; str d1, [x0]: the register each move copied from, and the one that was computed, after the step that did
        let w = steps(&[0x9100_0529, 0xaa09_03e3, 0x9e67_0061, 0xfd00_0001], |_, _| {});
        let in_x = |r, off| Spot::Reg(Loc { reg: Reg::X(r), off });
        let mut spots = Vec::new();
        // The sum is of 8 bytes, and the upper four of them are not what it is.
        assert_eq!(super::walk(&w, 3, 0x7004, 4, &mut spots), Ok((Walk::Unclear { at: 0 }, 4)));
        assert_eq!(spots, [(2, in_x(3, 4), 4), (1, in_x(9, 4), 4), (1, in_x(9, 4), 4)]);
        // add w9, w9, #1; mov w3, w9; str x3, [x0]: the number is widened by the move, and is in four bytes before it
        let w = steps(&[0x1100_0529, 0x2a09_03e3, 0xf900_0003], |i, x| if i > 0 { (x[9], x[3]) = (5, 5) });
        let mut spots = Vec::new();
        assert_eq!(super::walk(&w, 2, 0x7000, 8, &mut spots), Ok((Walk::Computed { at: 0 }, 4)));
        assert_eq!(spots, [(1, in_x(9, 0), 4), (1, in_x(9, 0), 4)]);
    }

    #[test]
    fn walk_stops_at_a_write_it_cannot_decode() {
        // The slot at x8 is a local one (sp <= x8 < fp). str xzr, [x8]; ldadd x1, x2, [x8]; ldr x0, [x8];
        // str x0, [sp, #8]: the ldadd wrote what the ldr read, so the older `str xzr` is not the origin.
        let local = |_: usize, x: &mut [u64; 32]| { x[8] = 0x2_0010; x[29] = 0x3_0000; };
        let w = steps(&[0xf900011f, 0xf8210102, 0xf9400100, 0xf90007e0], local);
        assert_eq!(walk(&w, 3, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x2_0010, at: 2 }));
        // dc zva, x8 in the same place
        let w = steps(&[0xf900011f, 0xd50b7428, 0xf9400100, 0xf90007e0], local);
        assert_eq!(walk(&w, 3, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x2_0010, at: 2 }));
        // without the atomic the older local store is found, as before: the zero register computed it
        let w = steps(&[0xf900011f, 0xf9400100, 0xf90007e0], local);
        assert_eq!(walk(&w, 2, 0x2_0008, 8), Ok(Walk::Computed { at: 0 }));
    }

    #[test]
    fn walk_follows_a_q_pair_copy() {
        // ldp q0, q1, [x1]; stp q0, q1, [x0, #32]: the 8 bytes at +40 are q1's, from x1 + 24
        let w = steps(&[0xad400420, 0xad010400], |_, _| {});
        assert_eq!(walk(&w, 1, 0x7000 + 32 + 16 + 8, 8), Ok(Walk::Mem { addr: 0x5000 + 16 + 8, at: 0 }));
        assert_eq!(walk(&w, 1, 0x7000 + 32 + 4, 4), Ok(Walk::Mem { addr: 0x5000 + 4, at: 0 }));
    }

    #[test]
    fn walk_stops_where_a_value_is_computed_or_the_window_begins() {
        // add x0, x0, #1; str x0, [sp, #8]: x0 changes across the add
        let w = steps(&[0x91000400, 0xf90007e0], |i, x| if i == 1 { x[0] = 0x7001 });
        assert_eq!(walk(&w, 1, 0x2_0008, 8), Ok(Walk::Computed { at: 0 }));
        // adds x0, x0, #0; str x0, [sp, #8]: the instruction adds nothing, whatever x0 is
        let w = steps(&[0xb1000000, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 1, 0x2_0008, 8), Ok(Walk::Before));
        // str x0, [sp, #8] alone: nothing before it
        let w = steps(&[0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 0, 0x2_0008, 8), Ok(Walk::Before));
        // str xzr, [x0]: a constant
        let w = steps(&[0xf900001f], |_, _| {});
        assert_eq!(walk(&w, 0, 0x7000, 8), Ok(Walk::Computed { at: 0 }));
        // a store that does not cover the bytes
        assert!(walk(&w, 0, 0x7008, 8).is_err());
        // a load of a different register is not the value's source: str x0 after ldr x1
        let w = steps(&[0xf9400d01, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 1, 0x2_0008, 8), Ok(Walk::Before));
    }
    #[test]
    fn a_trait_impl_of_the_runtime_is_not_the_programs() {
        assert!(!is_own_frame(&frame("<getter::tests::t::{closure#0} as core::ops::function::FnOnce<()>>::call_once", None)));
        assert!(is_own_frame(&frame("<getter::account::Account>::balance", None)));
        assert!(is_own_frame(&frame("<getter::A as getter::Tr>::f", None)));
        assert!(!is_own_frame(&frame("<alloc::vec::Vec<u8> as core::fmt::Debug>::fmt", None)));
    }

    #[test]
    fn walk_does_not_take_a_prologue_push_for_a_data_store() {
        // add x19, x19, #1; (callee) stp x20, x19, [sp, #-32]!; ldp x20, x19, [sp], #32; str x19, [x1]
        let sp = [0x2_0000u64, 0x2_0000, 0x1_ffe0, 0x2_0000];
        let w = steps(&[0x91000673, 0xa9be4ff4, 0xa8c24ff4, 0xf9000033], |i, x| {
            x[31] = sp[i]; x[29] = 0x3_0000;
            if i >= 1 { x[19] = 0x1234; }
        });
        assert_eq!(walk(&w, 3, 0x5000, 8), Ok(Walk::Computed { at: 0 }));
    }

    #[test]
    fn walk_stops_at_loads_it_does_not_decode_and_passes_compares() {
        // ld1 {v0.16b}, [x1]; ldr q1... : v0 is loaded by ld1, so a copy of an older v0 is not followed
        // ldp q0, q1, [x2]; ld1 {v0.16b}, [x1]; str q0, [x0]
        let w = steps(&[0xad400440, 0x4c407020, 0x3d800000], |_, _| {});
        assert_eq!(walk(&w, 2, 0x7000, 8), Ok(Walk::Computed { at: 1 }));
        // ldr x1, [x8, #24]; ldaxr x0, [x1]: x0 is loaded by an undecoded load, and unchanged
        let w = steps(&[0xf9400d00, 0xc85ffc20, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 2, 0x2_0008, 8), Ok(Walk::Computed { at: 1 }));
        // ldar x0, [x1] is an ordinary load: the walk reads x0 from where it was loaded
        let w = steps(&[0xf9400d00, 0xc8dffc20, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 2, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x5000, at: 1 }));
        // and stlr x0, [x1] an ordinary store: ldr x0, [x8, #24]; stlr x0, [x1]; ldr x2, [x1]; str x2, [sp, #8]
        let w = steps(&[0xf9400d00, 0xc89ffc20, 0xf9400022, 0xf90007e2], |_, _| {});
        assert_eq!(walk(&w, 3, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x9000 + 24, at: 0 }));
        // ldr x0, [x8, #24]; ccmp x1, x2, #0, ne; str x0, [sp, #8]: ccmp's low bits are flags, not x0
        let w = steps(&[0xf9400d00, 0xfa421020, 0xf90007e0], |_, _| {});
        assert_eq!(walk(&w, 2, 0x2_0008, 8), Ok(Walk::Mem { addr: 0x9000 + 24, at: 0 }));
        // ldr q0, [x8, #16]; fcmp d0, d1; str q0, [x0]: fcmp has opcode bits where a destination would be
        let w = steps(&[0x3dc00500, 0x1e612000, 0x3d800000], |_, _| {});
        assert_eq!(walk(&w, 2, 0x7000, 8), Ok(Walk::Mem { addr: 0x9000 + 16, at: 0 }));
    }

    #[test]
    fn walk_passes_a_word_that_left_the_followed_lanes_as_they_were() {
        // ldr q1, [x8]; <word>; str q1, [x0], followed from each of the four lanes, and which of them the word writes, a bit each
        for (word, written, asm) in [
            (0x1e38_0041u32, 0u32, "fcvtzs w1, s2"), (0x9e59_f041, 0, "fcvtzu x1, d2, #4"), (0x0e04_3c41, 0, "umov w1, v2.s[0]"),
            (0x0d40_8040, 0, "ld1 {v0.s}[0], [x2]"), (0x4c40_7040, 0, "ld1 {v0.16b}, [x2]"), (0x0d00_8041, 0, "st1 {v1.s}[0], [x2]"), (0x1e21_2040, 0, "fcmp s2, s1"),
            (0x1800_0101, 0, "ldr w1, <literal>"),
            (0x0d40_8041, 0b0001, "ld1 {v1.s}[0], [x2]"), (0x0d40_9041, 0b0010, "ld1 {v1.s}[1], [x2]"), (0x4e04_1c41, 0b0001, "ins v1.s[0], w2"),
            (0x6e1c_0441, 0b1000, "ins v1.s[3], v2.s[0]"), (0x9eaf_0041, 0b1100, "fmov v1.d[1], x2"), (0x4ea1_2841, 0b1100, "xtn2 v1.4s, v2.2d"),
            (0x0ea1_2841, 0b1111, "xtn v1.2s, v2.2d"), (0x4e04_0c41, 0b1111, "dup v1.4s, w2"), (0x4d40_c841, 0b1111, "ld1r {v1.4s}, [x2]"),
            (0x9c00_0101, 0b1111, "ldr q1, <literal>"), (0x4ea2_8421, 0b1111, "add v1.4s, v1.4s, v2.4s"),
        ] {
            let w = steps(&[0x3dc0_0101, word, 0x3d80_0001], |_, _| {});
            for lane in 0..4 {
                let there = Walk::Mem { addr: 0x9000 + 4 * lane, at: 0 };
                // A lane that was moved there came from a register that nothing in the window filled.
                let wrote = if crate::a64::lane_move(word).is_some() { Walk::Before } else { Walk::Computed { at: 1 } };
                assert_eq!(walk(&w, 2, 0x7000 + 4 * lane, 4), Ok(if written >> lane & 1 == 1 { wrote } else { there }), "{asm}: lane {lane}");
            }
            // Eight bytes, of which the word may have written half
            assert_eq!(walk(&w, 2, 0x7000, 8), Ok(if written & 3 != 0 { Walk::Computed { at: 1 } } else { Walk::Mem { addr: 0x9000, at: 0 } }), "{asm}: the lower half");
        }
    }

    #[test]
    fn walk_follows_a_copy_only_through_the_bytes_that_it_copies() {
        // How many bytes the word copies from x3 or v1, which were loaded from 0x9000, or from there itself; what it fills above them is its own: zeros, or a sign,
        // here a 0 too. A number that is wider than that is whole in the bytes it copies.
        let (from_x, from_v) = (0xf940_0103u32, 0x3dc0_0101u32); // ldr x3, [x8]; ldr q1, [x8]
        for (first, word, copied, asm) in [
            (Some(from_x), 0xaa03_03e9u32, 8u64, "mov x9, x3"), (Some(from_x), 0x2a03_03e9, 4, "mov w9, w3"), (Some(from_x), 0x9100_0069, 8, "add x9, x3, #0"),
            (Some(from_v), 0x1e60_4029, 8, "fmov d9, d1"), (Some(from_v), 0x1e20_4029, 4, "fmov s9, s1"), (Some(from_v), 0x4ea1_1c29, 16, "mov v9.16b, v1.16b"),
            (Some(from_v), 0x0ea1_1c29, 8, "mov v9.8b, v1.8b"), (Some(from_v), 0x9e66_0029, 8, "fmov x9, d1"), (Some(from_v), 0x1e26_0029, 4, "fmov w9, s1"),
            (Some(from_x), 0x9e67_0069, 8, "fmov d9, x3"), (Some(from_x), 0x1e27_0069, 4, "fmov s9, w3"),
            (None, 0xb940_0109, 4, "ldr w9, [x8]"), (None, 0x7940_0109, 2, "ldrh w9, [x8]"), (None, 0xb980_0109, 4, "ldrsw x9, [x8]"), (None, 0x3980_0109, 1, "ldrsb x9, [x8]"),
            (None, 0x79c0_0109, 2, "ldrsh w9, [x8]"), (None, 0x2940_2909, 4, "ldp w9, w10, [x8]"), (None, 0x6940_2909, 4, "ldpsw x9, x10, [x8]"), (None, 0x88df_fd09, 4, "ldar w9, [x8]"),
            (None, 0xbd40_0109, 4, "ldr s9, [x8]"), (None, 0xfd40_0109, 8, "ldr d9, [x8]"), (None, 0x3d40_0109, 1, "ldr b9, [x8]"), (None, 0x2d40_2909, 4, "ldp s9, s10, [x8]"),
        ] {
            let to_v = matches!(decode(word), Insn::Mov { rd: Reg::V(_), .. }) || matches!(decode(word), Insn::Load { regs, .. } if matches!(regs[0].0, Reg::V(_)));
            let words: Vec<u32> = first.into_iter().chain([word, if to_v { 0x3d80_0009 } else { 0xf900_0009 }]).collect(); // str q9, [x0]; str x9, [x0]
            let (w, at) = (steps(&words, |_, _| {}), words.len() - 2);
            for size in [1u64, 2, 4, 8] {
                for off in (0..if to_v { 16 } else { 8 }).step_by(size as usize) {
                    // A sign that was stored above its number and is read alone is a part of that.
                    let sign = asm.contains("rs") && (off < 4 || asm.contains(" x9")) || asm.starts_with("ldpsw");
                    let expected = if off < copied { (Walk::Mem { addr: 0x9000 + off, at: 0 }, size.min(copied - off)) } else { (if sign { Walk::Unclear { at } } else { Walk::Computed { at } }, size) };
                    assert_eq!(super::walk(&w, at + 1, 0x7000 + off, size, &mut Vec::new()), Ok(expected), "{asm}: {size} bytes from byte {off}");
                }
            }
        }
    }

    /// A step that widens a number, or puts it in a register beside another, does not compute it. One that cuts it does, and one that changes what lies above
    /// the bytes that are followed.
    #[test]
    fn walk_follows_a_number_that_was_widened_or_packed() {
        const MINUS_7: u64 = -7i64 as u64;
        // ldr x3, [x8]; <word>; str x9, [x0]: x3 before the word and x9 after it, the bytes followed, and where in x3 they were and how many of them
        for (word, before, after, (off, size), there, asm) in [
            (0x9340_7c69u32, 0xffff_fff9u64, MINUS_7, (0u64, 8u64), Some((0u64, 4u64)), "sxtw x9, w3"), (0x9340_7c69, MINUS_7, MINUS_7, (0, 8), Some((0, 4)), "sxtw x9, w3, of 64 bits"),
            (0x9340_7c69, 7, 7, (0, 8), Some((0, 4)), "sxtw x9, w3, of 7"), (0x9340_7c69, 1 << 32 | 7, 7, (0, 8), None, "sxtw x9, w3, which cuts a number"),
            (0xb260_7c69, 7, 0xffff_ffff_0000_0007, (0, 8), None, "orr x9, x3, #0xffffffff00000000, which is no sign of 7"),
            (0x9340_1c69, 0xf9, MINUS_7, (0, 4), Some((0, 1)), "sxtb x9, w3, of a lower half"), (0x1300_1c69, 0xf9, 0xffff_fff9, (0, 4), Some((0, 1)), "sxtb w9, w3"), (0x1300_1c69, 0xf9, 0xffff_fff9, (0, 8), None, "sxtb w9, w3, as 64 bits, where it is 4294967289"),
            (0x9240_1c69, 7, 7, (0, 8), Some((0, 1)), "and x9, x3, #0xff"), (0x9240_1c69, 0x107, 7, (0, 8), None, "and x9, x3, #0xff, which cuts a number"),
            (0x2a03_03e9, 7, 7, (0, 8), Some((0, 4)), "mov w9, w3"), (0x2a03_03e9, 1 << 32 | 7, 7, (0, 8), None, "mov w9, w3, which cuts a number"),
            (0x2a03_03e9, 1 << 32 | 7, 7, (0, 4), None, "mov w9, w3, which cuts a number, of a lower half"),
            (0x2a03_03e9, MINUS_7, 0xffff_fff9, (0, 4), Some((0, 4)), "mov w9, w3, of -7"), (0x2a03_03e9, MINUS_7, 0xffff_fff9, (0, 8), None, "mov w9, w3, of -7 as 64 bits, where it is 4294967289"),
            (0xaa04_8069, 7, 7, (0, 4), Some((0, 4)), "orr x9, x3, x4, lsl #32: the lower"), (0xaa04_8069, 7, 7, (0, 8), None, "orr x9, x3, x4, lsl #32: both"), (0xaa03_8089, 7, 7 << 32, (4, 4), None, "orr x9, x4, x3, lsl #32: the upper, which could be of x4 too"),
            (0xaa03_0089, 7, 7, (0, 4), None, "orr x9, x4, x3, which could be of both"),
            (0xb360_7c69, 7, 7 << 32, (4, 4), Some((0, 4)), "bfi x9, x3, #32, #32"), (0xd360_fc69, 7 << 32, 7, (0, 4), None, "lsr x9, x3, #32, which takes a part out"),
            (0xb260_7c69, 7, 0xffff_ffff_0000_0007, (0, 4), None, "orr x9, x3, #0xffffffff00000000, of a lower half"), (0x2a03_03e9, 0xffff_ffff_0000_0007, 7, (0, 4), None, "mov w9, w3, of what is no sign of 7"),
            (0x9240_3c69, 210_003, 13395, (0, 2), None, "and x9, x3, #0xffff, of 210003"), (0x9240_3c69, 13395, 13395, (0, 2), Some((0, 2)), "and x9, x3, #0xffff, of 13395"),
            (0x9240_1c69, 2100, 52, (0, 1), None, "and x9, x3, #0xff, of 2100"), (0x9240_1c69, 52, 52, (0, 1), Some((0, 1)), "and x9, x3, #0xff, of 52"), (0x9240_1c69, MINUS_7, 249, (0, 1), None, "and x9, x3, #0xff, of -7"),
            (0x9240_2c69, 0x7834, 0x834, (0, 1), None, "and x9, x3, #0xfff"), (0x9240_2c69, 0x834, 0x834, (0, 1), Some((0, 1)), "and x9, x3, #0xfff, of less"),
            (0xd274_0069, 4148, 52, (0, 1), None, "eor x9, x3, #0x1000"), (0xd274_0069, 52, 4148, (0, 1), None, "eor x9, x3, #0x1000, of 52"),
            (0x9273_f869, 4148, 52, (0, 1), None, "and x9, x3, #~0x1000"), (0x9273_f869, 52, 52, (0, 1), Some((0, 1)), "and x9, x3, #~0x1000, of 52"),
            (0xd140_0469, 4148, 52, (0, 1), None, "sub x9, x3, #1, lsl #12"), (0x9140_0469, 52, 4148, (0, 1), None, "add x9, x3, #1, lsl #12"),
            (0x9340_7c69, 0xffff_fff9, MINUS_7, (0, 1), Some((0, 1)), "sxtw x9, w3, of its lowest byte"), (0x1300_1c69, 0x7f9, 0xffff_fff9, (0, 1), None, "sxtb w9, w3, which cuts a number"),
            (0xaa04_8069, 7, 9 << 32 | 7, (0, 4), Some((0, 4)), "orr x9, x3, x4, lsl #32, of 7 and 9"), (0xaa04_8069, 1 << 32 | 7, 9 << 32 | 7, (0, 4), None, "orr x9, x3, x4, lsl #32, where x3 has more"),
            (0x9340_7c69, 0xffff_f7cc, -2100i64 as u64, (0, 1), Some((0, 1)), "sxtw x9, w3, of the lowest byte of -2100"), (0xaa04_8069, 2100, 9 << 32 | 2100, (0, 1), Some((0, 1)), "orr x9, x3, x4, lsl #32, of the lowest byte of 2100"),
            (0x9100_0469, 6, 7, (0, 8), None, "add x9, x3, #1"), (0x9100_0469, 0x700, 0x701, (1, 1), None, "add x9, x3, #1, and a byte it left alone"),
            (0x9b03_7c69, 1, 1, (0, 8), None, "mul x9, x3, x3"), (0xdac0_1069, 0, 64, (0, 8), None, "clz x9, x3"), (0xaa23_03e9, !7, 7, (0, 8), None, "mvn x9, x3"),
            (0x9a84_0069, 7, 7, (0, 8), None, "csel x9, x3, x4, eq"), (0xdac0_0c69, 0, 0, (0, 8), None, "rev x9, x3"),
        ] {
            let w = steps(&[0xf940_0103, word, 0xf900_0009], |i, x| (x[3], x[9]) = (if i > 0 { before } else { 0 }, if i > 1 { after } else { 0 }));
            let (end, whole) = super::walk(&w, 2, 0x7000 + off, size, &mut Vec::new()).unwrap();
            // Of what was read as 8 bytes nothing says that it is one number.
            match there {
                Some((at, of)) => assert_eq!((end, whole), (Walk::Mem { addr: 0x9000 + at, at: 0 }, of), "{asm}"),
                None => assert!(matches!(end, Walk::Computed { at: 1 } | Walk::Unclear { at: 1 | 2 }) && whole == size, "{asm}: {end:?}"),
            }
            // ldr x10, [x8]; add x3, x10, #1; <word>; str x9, [x0]: a sum of 8 bytes is one, and the word that changed it is known, unless what it left is more
            // than the bytes that are followed.
            let w = steps(&[0xf940_010a, 0x9100_0543, word, 0xf900_0009], |i, x| {
                x[10] = if i > 0 { u64::wrapping_sub(before, 1) } else { 0 };
                (x[3], x[9]) = (if i > 1 { before } else { 0 }, if i > 2 { after } else { 0 });
            });
            let (end, whole) = super::walk(&w, 3, 0x7000 + off, size, &mut Vec::new()).unwrap();
            let left = if off + size < 8 { after >> (8 * (off + size)) } else { 0 };
            let sign = after >> (8 * (off + size) - 1) & 1 == 1 && (left == u64::MAX >> (8 * (off + size) % 64) || left == u64::from(u32::MAX) >> (8 * (off + size)).min(32));
            // With nothing above them that is of the number, and nothing below.
            let all = (left == 0 || sign) && off == 0;
            match there {
                Some((_, of)) => assert!(whole == of && (end == Walk::Computed { at: 1 } || !all && matches!(end, Walk::Unclear { .. })), "{asm}, of a sum: {end:?}"),
                None if all => assert_eq!((end, whole), (Walk::Computed { at: 2 }, size), "{asm}, of a sum"),
                None => assert!(matches!(end, Walk::Unclear { at: 2 | 3 }) && whole == size, "{asm}, of a sum: {end:?}"),
            }
        }
        // ldr x10, [x8]; ldp w5, w7, [x1]; add w5, w5, #1, which makes a 7; <made>; <word>; str x9, [x0]: a 5 above the followed 7 becomes a 9, or a 0 by the last.
        for (word, after, asm) in [(0xb360_7c89u32, 9 << 32 | 7, "bfi x9, x4, #32, #32"), (0xf2c0_0129, 9 << 32 | 7, "movk x9, #9, lsl #32"), (0x9240_7d29, 7, "and x9, x9, #0xffffffff")] {
            // ldr x9, [x8]; add x9, x10, #1; orr x9, x5, x7, lsl #32: it is not known whether the 5 was of one number with the 7; it was; and it was not
            // `movk` leaves the 16 highest bits of the sum, which are zeros here.
            let sum = if word == 0xf2c0_0129 { Walk::Unclear { at: 4 } } else { Walk::Computed { at: 4 } };
            for (made, expected) in [(0xf940_0109u32, Walk::Unclear { at: 4 }), (0x9100_0549, sum), (0xaa07_80a9, Walk::Computed { at: 2 })] {
                let w = steps(&[0xf940_010a, 0x2940_1c25, 0x1100_04a5, made, word, 0xf900_0009], |i, x| {
                    x[10] = if i > 0 { 5 << 32 | 6 } else { 0 };
                    (x[5], x[7]) = ([0, 0, 6, 7][i.min(3)], if i > 1 { 5 } else { 0 });
                    (x[4], x[9]) = (9, [0, 5 << 32 | 7, after][i.saturating_sub(3).min(2)]);
                });
                assert_eq!(super::walk(&w, 5, 0x7000, 4, &mut Vec::new()), Ok((expected, 4)), "{asm}, after {made:08x}");
            }
        }
        // ldr x10, [x8]; ldp w5, w7, [x1]; add w5, w5, #1, which makes a 7; <made>; <word>; str x9, [x0]: only 16 bits of what is above the 7 are changed
        for (word, top, there, asm) in [
            (0xb360_3c89u32, 2u64, 9u64, "bfi x9, x4, #32, #16"), (0xf2c0_0129, 2, 9, "movk x9, #9, lsl #32"), (0x9250_bd29, 2, 0, "and x9, x9, #0xffff0000ffffffff"), (0x9250_bd29, 0, 0, "the same with nothing above that"),
        ] {
            // Of a sum there is still more of it above the 7, unless the mask left nothing there. Beside a 9 that can be a number of its own.
            let sum = match (top, there) { (0, _) => Walk::Computed { at: 4 }, (_, 0) => Walk::Unclear { at: 5 }, _ => Walk::Unclear { at: 4 } };
            // ldr x9, [x8]; add x9, x10, #1; orr x9, x5, x7, lsl #32
            for (made, expected) in [(0xf940_0109u32, Walk::Unclear { at: 4 }), (0x9100_0549, sum), (0xaa07_80a9, Walk::Computed { at: 2 })] {
                let w = steps(&[0xf940_010a, 0x2940_1c25, 0x1100_04a5, made, word, 0xf900_0009], |i, x| {
                    x[10] = if i > 0 { top << 48 | 5 << 32 | 6 } else { 0 };
                    (x[5], x[7]) = ([0, 0, 6, 7][i.min(3)], if i > 1 { top << 16 | 5 } else { 0 });
                    (x[4], x[9]) = (9, [0, top << 48 | 5 << 32 | 7, top << 48 | there << 32 | 7][i.saturating_sub(3).min(2)]);
                });
                assert_eq!(super::walk(&w, 5, 0x7000, 4, &mut Vec::new()), Ok((expected, 4)), "{asm}, after {made:08x}");
            }
        }
        // ldr x3, [x8]; mov w4, #255 (mov x4, #4096); <word>; str x9, [x0]: what is above the 52 is from x4 too, and no number that was put there
        for (constant, word, before, after, there, asm) in [
            (0x5280_1fe4u32, 0x8a04_0069u32, 2100u64, 52u64, None, "and x9, x3, x4"), (0x5280_1fe4, 0x8a04_0069, 52, 52, Some(0), "and x9, x3, x4, of 52"),
            (0xd282_0004, 0xca04_0069, 52, 4148, None, "eor x9, x3, x4"), (0xd282_0004, 0xaa04_0069, 52, 4148, None, "orr x9, x3, x4"),
        ] {
            let w = steps(&[0xf940_0103, constant, word, 0xf900_0009], |i, x| {
                x[3] = if i > 0 { before } else { 0 };
                x[4] = if i < 2 { 0 } else if constant == 0x5280_1fe4 { 255 } else { 4096 };
                x[9] = if i > 2 { after } else { 0 };
            });
            let (end, whole) = super::walk(&w, 3, 0x7000, 1, &mut Vec::new()).unwrap();
            assert!(whole == 1 && there.map_or(matches!(end, Walk::Unclear { at: 2 | 3 } | Walk::Computed { at: 2 }), |at| end == Walk::Mem { addr: 0x9000, at }), "{asm}: {end:?}");
        }
        // ldr x3, [x8]; fmov s9, w3; str s9, [x0]
        for (before, there) in [(7, Some(0)), (MINUS_7, Some(0)), (1 << 32 | 7, None)] {
            let w = steps(&[0xf940_0103, 0x1e27_0069, 0xbd00_0009], |i, x| x[3] = if i > 0 { before } else { 0 });
            let end = there.map_or(Walk::Unclear { at: 1 }, |at| Walk::Mem { addr: 0x9000, at });
            assert_eq!(super::walk(&w, 2, 0x7000, 4, &mut Vec::new()), Ok((end, 4)), "fmov s9, w3, of {before:#x}");
        }
        // ldrh w3, [x8]; orr x9, x3, x4, lsl #32; str x9, [x0]: the code has zeros between the two
        let w = steps(&[0x7940_0103, 0xaa04_8069, 0xf900_0009], |i, x| (x[3], x[9]) = (if i > 0 { 7 } else { 0 }, if i > 1 { 9 << 32 | 7 } else { 0 }));
        assert_eq!(super::walk(&w, 2, 0x7000, 4, &mut Vec::new()), Ok((Walk::Mem { addr: 0x9000, at: 0 }, 2)));
        // ldr x3, [x8]; mov w4, w5; orr x9, x4, x3, lsl #32; str x9, [x0]: the upper, where x4 has nothing
        let w = steps(&[0xf940_0103, 0x2a05_03e4, 0xaa03_8089, 0xf900_0009], |i, x| (x[3], x[9]) = (if i > 0 { 7 } else { 0 }, if i > 2 { 7 << 32 } else { 0 }));
        assert_eq!(super::walk(&w, 3, 0x7004, 4, &mut Vec::new()), Ok((Walk::Mem { addr: 0x9000, at: 0 }, 4)));
        // add w8, w8, #1; str w8, [x0]; ldr w1, [x0]; stur x1, [x29, #-16]: read from there in 4 bytes, and computed before that
        let w = steps(&[0x1100_0508, 0xb900_0008, 0xb940_0001, 0xf81f_03a1], |i, x| { x[31] = 0xffc0; x[8] = if i > 0 { 7 } else { 6 }; if i > 2 { x[1] = 7 } });
        assert_eq!(super::walk(&w, 3, 0x1_0000 - 16, 8, &mut Vec::new()), Ok((Walk::Mem { addr: 0x7000, at: 2 }, 4)));
        // ldr q1, [x8]; <word>; str q9 or x9, [x0]: lanes
        for (word, (off, size), there, asm) in [
            (0x6e0c_4429u32, (4u64, 4u64), Some((8u64, 4u64)), "mov v9.s[1], v1.s[2]"), (0x6e0c_4429, (5, 2), Some((9, 2)), "mov v9.s[1], v1.s[2], of a part"),
            (0x6e0c_4429, (4, 8), None, "mov v9.s[1], v1.s[2], and a lane beside it"), (0x4e0c_0429, (8, 4), Some((4, 4)), "dup v9.4s, v1.s[1]"),
            (0x4e0c_0429, (0, 8), None, "dup v9.4s, v1.s[1], two of them"), (0x0e0c_0429, (4, 4), Some((4, 4)), "dup v9.2s, v1.s[1]"), (0x0e0c_0429, (8, 4), None, "dup v9.2s, v1.s[1], above it"), (0x5e0c_0429, (0, 8), Some((4, 4)), "mov s9, v1.s[1]"),
            (0x0e0c_3c29, (0, 8), Some((4, 4)), "umov w9, v1.s[1]"), (0x9eae_0029, (0, 8), Some((8, 8)), "fmov x9, v1.d[1]"), (0x0e0b_2c29, (0, 4), Some((5, 1)), "smov w9, v1.b[5]"),
        ] {
            let store = if matches!(crate::a64::lane_move(word).unwrap().rd, Reg::V(_)) { 0x3d80_0009 } else { 0xf900_0009 };
            let w = steps(&[0x3dc0_0101, word, store], |_, _| {});
            let expected = there.map_or((Walk::Computed { at: 1 }, size), |(at, size)| (Walk::Mem { addr: 0x9000 + at, at: 0 }, size));
            assert_eq!(super::walk(&w, 2, 0x7000 + off, size, &mut Vec::new()), Ok(expected), "{asm}");
        }
        // ldrsb w9, [x8]; str x9, [x0]: below zero, a 32-bit number, which is not the byte's
        let w = steps(&[0x39c0_0109, 0xf900_0009], |i, x| if i > 0 { x[9] = 0xffff_fff9 });
        assert_eq!(super::walk(&w, 1, 0x7000, 8, &mut Vec::new()), Ok((Walk::Computed { at: 0 }, 8)));
        assert_eq!(super::walk(&w, 1, 0x7000, 4, &mut Vec::new()), Ok((Walk::Mem { addr: 0x9000, at: 0 }, 1)));
    }

    /// A step that keeps the lowest bytes of a register and drops what lay above them cut a number where that was one, and took it from beside another where that
    /// was put there. Where nothing says which, neither is said. A store is as silent: it stops the walk, and is not said to have computed anything.
    #[test]
    fn a_step_that_drops_what_lies_above_a_number_cut_it_only_where_that_was_one() {
        #[derive(Clone, Copy, Debug)]
        enum Of { Sum, Read, Pair }
        const HIGH: u64 = 9 << 32;
        // The word, what x9 holds before it and after it, the store of x9 or of x3, and the bytes of what that wrote that are followed. x3 is 5 << 32 | 7.
        for (word, before, after, store, off, asm) in [
            (0x2a03_03e9u32, 0u64, 7u64, 0xf900_0009u32, 0u64, "mov w9, w3"), (0x9240_7c69, 0, 7, 0xf900_0009, 0, "and x9, x3, #0xffffffff"), (0x9340_7c69, 0, 7, 0xf900_0009, 0, "sxtw x9, w3"),
            (0xb340_7c69, HIGH, HIGH | 7, 0xf900_0009, 0, "bfxil x9, x3, #0, #32"), (0xb360_7c69, 9, 7 << 32 | 9, 0xf900_0009, 4, "bfi x9, x3, #32, #32"),
            (0xaa03_8089, 0, 7 << 32 | 9, 0xf900_0009, 4, "orr x9, x4, x3, lsl #32"), (0xb900_0003, 0, 0, 0, 0, "str w3, [x0]"),
        ] {
            for of in [Of::Sum, Of::Read, Of::Pair] {
                // ldr x10, [x8]; ldp w5, w7, [x1]; add w5, w5, #1, which makes the 7; then add x3, x10, #1; ldr x3, [x8]; or orr x3, x5, x7, lsl #32; and mov w4, w11
                let made = match of { Of::Sum => 0x9100_0543u32, Of::Read => 0xf940_0103, Of::Pair => 0xaa07_80a3 };
                let words = [0xf940_010a, 0x2940_1c25, 0x1100_04a5, made, 0x2a0b_03e4, word, store];
                let words = &words[..if store == 0 { 6 } else { 7 }];
                let w = steps(words, |i, x| {
                    (x[10], x[11]) = (if i > 0 { 5 << 32 | 6 } else { 0 }, 9);
                    (x[5], x[7]) = ([0, 0, 6, 7][i.min(3)], if i > 1 { 5 } else { 0 });
                    (x[3], x[4], x[9]) = (if i > 3 { 5 << 32 | 7 } else { 0 }, if i > 4 { 9 } else { 0 }, if i > 5 { after } else { before });
                });
                let end = super::walk(&w, words.len() - 1, 0x7000 + off, 4, &mut Vec::new()).unwrap().0;
                let expected = match of {
                    Of::Pair => Walk::Computed { at: 2 },
                    Of::Sum if store != 0 => Walk::Computed { at: 5 },
                    _ => Walk::Unclear { at: 5 },
                };
                assert_eq!(end, expected, "{asm}, of a {of:?}");
            }
        }
        // The same of what lies below: the word, what x9 holds after it, the store, and the byte of what that wrote that is followed; x3 is 5 << 32 | 7.
        for (word, after, store, off, asm) in [
            (0xd360_fc69u32, 5u64, 0xf900_0009u32, 0u64, "lsr x9, x3, #32"), (0xb360_fc69, 5, 0xf900_0009, 0, "bfxil x9, x3, #32, #32"), (0, 0, 0xf900_0003, 4, "str x3, [x0], of which a load took the upper half"),
        ] {
            for of in [Of::Sum, Of::Read, Of::Pair] {
                // ldr x10, [x8]; ldp w5, w7, [x1]; add w7, w7, #1, which makes the 5; then add x3, x10, #1; ldr x3, [x8]; or orr x3, x5, x7, lsl #32
                let made = match of { Of::Sum => 0x9100_0543u32, Of::Read => 0xf940_0103, Of::Pair => 0xaa07_80a3 };
                let words = [0xf940_010a, 0x2940_1c25, 0x1100_04e7, made, word, store];
                let words: Vec<u32> = words.into_iter().filter(|w| *w != 0).collect();
                let w = steps(&words, |i, x| {
                    x[10] = if i > 0 { 5 << 32 | 6 } else { 0 };
                    (x[5], x[7]) = (if i > 1 { 7 } else { 0 }, [0, 0, 4, 5][i.min(3)]);
                    (x[3], x[9]) = (if i > 3 { 5 << 32 | 7 } else { 0 }, if i > 4 { after } else { 0 });
                });
                let end = super::walk(&w, words.len() - 1, 0x7000 + off, 4, &mut Vec::new()).unwrap().0;
                let expected = match of {
                    Of::Pair => Walk::Computed { at: 2 },
                    Of::Sum if word != 0 => Walk::Computed { at: 4 },
                    Of::Read if word == 0 => Walk::Mem { addr: 0x9004, at: 3 },
                    _ => Walk::Unclear { at: 4 },
                };
                assert_eq!(end, expected, "{asm}, of a {of:?}");
            }
        }
        // What the step put there itself it made, whatever lies beside it: a field that is set to 0 or 9 in a register with others, and zeros above a number.
        for (word, off, size, after, asm) in [
            (0x9250_bd29u32, 4, 2, 6u64 << 48 | 7, "and x9, x9, #0xffff0000ffffffff"), (0x2a09_03e9, 4, 4, 7, "mov w9, w9"), (0x9240_bd29, 6, 2, 5 << 32 | 7, "and x9, x9, #0xffffffffffff"),
            (0x9260_7d29, 0, 4, 6 << 48 | 5 << 32, "and x9, x9, #0xffffffff00000000"), (0xf2c0_0129, 4, 2, 6 << 48 | 9 << 32 | 7, "movk x9, #9, lsl #32"),
        ] {
            // ldr x9, [x8]; <word>; str x9, [x0]
            let w = steps(&[0xf940_0109, word, 0xf900_0009], |i, x| x[9] = [0, 6 << 48 | 5 << 32 | 7, after][i]);
            assert_eq!(super::walk(&w, 2, 0x7000 + off, size, &mut Vec::new()), Ok((Walk::Computed { at: 1 }, size)), "{asm}");
        }
        // Another step made neither: movz x9, #0x7; <word>; str x9, [x0], followed from the upper four bytes, which `movz` made 0; x10 is 5.
        for (word, asm) in [(0xb340_7d49u32, "bfxil x9, x10, #0, #32"), (0xf280_00a9, "movk x9, #5")] {
            let w = steps(&[0xd280_00e9, word, 0xf900_0009], |i, x| (x[9], x[10]) = ([0, 7, 5][i], 5));
            assert_eq!(super::walk(&w, 2, 0x7004, 4, &mut Vec::new()), Ok((Walk::Computed { at: 0 }, 4)), "{asm}");
        }
        // <x9>; and x8, x9, #0xffffffff00000000; mov w10, w10; orr x9, x8, x10: `orr` only left the zeros that both have there, and handed on the 5.
        for (made, x8, expected, asm) in [(0xd280_00e9u32, 0u64, Walk::Unclear { at: 3 }, "movz x9, #7"), (0xd2c0_00a9, 5 << 32, Walk::Computed { at: 0 }, "movz x9, #5, lsl #32")] {
            let w = steps(&[made, 0x9260_7d28, 0x2a0a_03ea, 0xaa0a_0109, 0xf900_0009], |i, x| (x[8], x[9], x[10]) = (x8, [0, x8 | 7, x8 | 7, x8 | 7, x8 | 5][i], 5));
            assert_eq!(super::walk(&w, 4, 0x7004, 4, &mut Vec::new()), Ok((expected, 4)), "{asm}");
        }
        // ldr x10, [x8]; add x3, x10, #1; <up>; <down>; str x9, [x0]. A number is as it was where it is taken down by as much as it was put up. The 5 that is taken
        // out of 0x50000, which a mask left, or out of 5 << 16 by 8, is no step's before.
        for (up, down, word, value, expected, asm) in [
            (0xd370_bc63u32, 0xd350_fc69u32, 5u64 << 16, 5u64, Walk::Computed { at: 1 }, "lsl x3, x3, #16; lsr x9, x3, #16"),
            (0x9270_bc63, 0xd350_fc69, 0x5_0000, 5, Walk::Unclear { at: 3 }, "and x3, x3, #0xffffffffffff0000; lsr x9, x3, #16"),
            (0xd370_bc63, 0xd348_fc69, 5 << 16, 5 << 8, Walk::Unclear { at: 3 }, "lsl x3, x3, #16; lsr x9, x3, #8"),
        ] {
            let sum = if up == 0x9270_bc63 { 0x5_1234 } else { 5 };
            let w = steps(&[0xf940_010a, 0x9100_0543, up, down, 0xf900_0009], |i, x| (x[10], x[3], x[9]) = (sum - 1, [0, 0, sum, word, word][i], if i > 3 { value } else { 0 }));
            assert_eq!(super::walk(&w, 4, 0x7000, 4, &mut Vec::new()), Ok((expected, 4)), "{asm}");
        }
        // Of constants alone: movz x10, #0x8001, lsl #16; movz x11, #4; mul x3, x10, x11, a number whose upper half is 2, or add w3, w10, #1, above which are zeros of
        // its own; then lsr x9, x3, #32; str x9, [x0]
        for (made, after, expected, asm) in [(0x9b0b_7d43u32, 0x2_0004_0000u64, Walk::Computed { at: 3 }, "mul x3, x10, x11"), (0x1100_0543, 0x8001_0001, Walk::Computed { at: 2 }, "add w3, w10, #1")] {
            let w = steps(&[0xd2b0_002a, 0xd280_008b, made, 0xd360_fc69, 0xf900_0009], |i, x| (x[10], x[11], x[3], x[9]) = (0x8001_0000, 4, if i > 2 { after } else { 0 }, if i > 3 { after >> 32 } else { 0 }));
            assert_eq!(super::walk(&w, 4, 0x7000, 4, &mut Vec::new()), Ok((expected, 4)), "{asm}");
        }
        // Four bits of a byte that was read, which can be a number of their own or a part of one: ldrb w3, [x8]; ubfx w9, w3, #4, #4; str w9, [x0]. And of a sum.
        for (made, word, expected) in [(0x3940_0103u32, 0x5304_1c69u32, Walk::Unclear { at: 2 }), (0x3940_0103, 0x1200_0c69, Walk::Unclear { at: 2 }), (0x9100_0543, 0xd344_1c69, Walk::Computed { at: 2 })] {
            let w = steps(&[0xf940_010a, made, word, 0xb900_0009], |i, x| (x[10], x[3], x[9]) = (0x52, if i > 1 { 0x53 } else { 0 }, if i > 2 { if word == 0x1200_0c69 { 3 } else { 5 } } else { 0 }));
            assert_eq!(super::walk(&w, 3, 0x7000, 4, &mut Vec::new()), Ok((expected, 4)), "{word:08x}, after {made:08x}");
        }
        // By a constant that is in a register: ldr x3, [x8]; movn x11, #0xff, lsl #16; and x9, x3, x11; or movz x11, #0xff, lsl #16; bic x9, x3, x11; str x9, [x0]
        for (movz, mask, word) in [(0x92a0_1febu32, !0xff_0000u64, 0x8a0b_0069u32), (0xd2a0_1feb, 0xff_0000, 0x8a2b_0069)] {
            let w = steps(&[0xf940_0103, movz, word, 0xf900_0009], |i, x| (x[3], x[11], x[9]) = (if i > 0 { 0x5_0708 } else { 0 }, if i > 1 { mask } else { 0 }, if i > 2 { 0x0708 } else { 0 }));
            assert_eq!(super::walk(&w, 3, 0x7000, 2, &mut Vec::new()), Ok((Walk::Unclear { at: 2 }, 2)), "{word:08x}");
        }
        // One byte of four that were read and turned round: ldr w3, [x8]; rev w9, w3
        let w = steps(&[0xb940_0103, 0x5ac0_0869, 0xd503_201f], |i, x| (x[3], x[9]) = (if i > 0 { 0x0102_0300 } else { 0 }, if i > 1 { 0x0003_0201 } else { 0 }));
        assert_eq!(crate::slice::moved(&w, 1, Loc { reg: Reg::X(9), off: 2 }, 1, false), crate::slice::Moved::Unclear);
        // ldr x10, [x8]; add x3, x10, #1, which is -7; <word>; <load>; str x9, [x0]: in 8 bytes it is 4294967289, which only the word made; a 4-byte number is -7
        for (word, load, plain) in [(0x2a03_03e9u32, 0xd503_201fu32, true), (0xb900_0be3, 0xb940_0be9, true), (0xb900_0be3, 0xb980_0be9, false)] {
            let minus_7 = -7i64 as u64;
            let w = steps(&[0xf940_010a, 0x9100_0543, word, load, 0xf900_0009], |i, x| {
                (x[10], x[3]) = (if i > 0 { minus_7 - 1 } else { 0 }, if i > 1 { minus_7 } else { 0 });
                x[29] = 0x3_0000;
                x[9] = if i > if load == 0xd503_201f { 2 } else { 3 } { if plain { 0xffff_fff9 } else { minus_7 } } else { 0 };
            });
            let end = |size| super::walk(&w, 4, 0x7000, size, &mut Vec::new()).unwrap().0;
            let whole = if !plain { Walk::Computed { at: 1 } } else if load == 0xd503_201f { Walk::Computed { at: 2 } } else { Walk::Unclear { at: 2 } };
            assert_eq!((end(8), end(4)), (whole, Walk::Computed { at: 1 }), "{word:08x} {load:08x}");
            // In 4 bytes of a type without a sign it is 4294967289 too.
            let of_4 = super::walk_from(&w, 4, 0x7000, (4, true), &mut Vec::new()).unwrap().0;
            assert_eq!(of_4, if load == 0xd503_201f { Walk::Computed { at: 2 } } else { Walk::Unclear { at: if plain { 2 } else { 4 } } }, "{word:08x} {load:08x}");
        }
        // ldr x10, [x8]; add x3, x10, #1; str x3, [x0], of which a load took the lower 4 bytes later: the sum is not what they are. Of what was only read, or put
        // beside another, nothing is said.
        for (made, expected) in [(0x9100_0543u32, Walk::Unclear { at: 2 }), (0xf940_0103, Walk::Mem { addr: 0x9000, at: 1 }), (0xaa07_80a3, Walk::Before)] {
            let w = steps(&[0xf940_010a, made, 0xf900_0003], |i, x| {
                (x[10], x[5], x[7]) = (if i > 0 { 5 << 32 | 6 } else { 0 }, 7, 5);
                x[3] = if i > 1 { 5 << 32 | 7 } else { 0 };
            });
            assert_eq!(super::walk(&w, 2, 0x7000, 4, &mut Vec::new()).unwrap().0, expected, "{made:08x}");
        }
    }

    #[test]
    fn the_writers_that_are_not_arithmetic_are_named() {
        // Each word beside the assembly that clang produced it from.
        assert!(computes_x(0x9e780000, 0)); // fcvtzs x0, d0
        assert!(computes_x(0x1e390000, 0)); // fcvtzu w0, s0
        assert!(computes_x(0x9eae0020, 0)); // fmov x0, v1.d[1]
        assert!(computes_x(0x0e013c20, 0)); // umov w0, v1.b[0]
        assert!(computes_x(0x4e012c20, 0)); // smov x0, v1.b[0]
        assert!(computes_x(0xd53bd060, 0)); // mrs x0, tpidrro_el0
        assert!(!computes_x(0x9e780000, 1), "fcvtzs x0 does not write x1");
        assert!(!computes_x(0x9e620020, 0), "scvtf d0, x1 fills d0");
        assert!(!computes_x(0x9e670000, 0), "fmov d0, x0 fills d0");
        assert!(!computes_x(0x1e612000, 0), "fcmp d0, d1 has flag bits where a register would be");
        assert!(loads_x(0xf8200420, 0)); // ldraa x0, [x1]
        assert!(loads_x(0xf8400820, 0)); // ldtr x0, [x1]
        assert!(!loads_x(0xf8000820, 0), "sttr x0, [x1] is a store");
        assert!(loads_x(0xd9400020, 0)); // ldapur x0, [x1]
        // A pair names two registers: ldxp and ldaxp fill Rt and Rt2, casp writes the old values to Rs and the next register.
        assert!(loads_x(0xc87f0440, 0) && loads_x(0xc87f0440, 1) && !loads_x(0xc87f0440, 2)); // ldxp x0, x1, [x2]
        assert!(loads_x(0xc87f8440, 1)); // ldaxp x0, x1, [x2]
        assert!(loads_x(0x887f0440, 1)); // ldxp w0, w1, [x2]
        assert!(loads_x(0x48207c82, 0) && loads_x(0x48207c82, 1)); // casp x0, x1, x2, x3, [x4]
        assert!(!loads_x(0x48207c82, 2) && !loads_x(0x48207c82, 3), "casp reads x2 and x3");
        assert!(loads_x(0x4860fc82, 1) && !loads_x(0x4860fc82, 2), "and so does caspal, whose bit 22 is the acquire flag");
        assert!(loads_x(0xc8a07c41, 0) && !loads_x(0xc8a07c41, 1), "cas x0, x1, [x2] writes x0 and reads x1");
        assert!(loads_x(0xc8250440, 5) && !loads_x(0xc8250440, 1), "stxp w5, x0, x1, [x2] reports a status in w5");
        assert!(!loads_x(0xc89f7c20, 0), "stllr x0, [x1] writes no register");
    }

    #[test]
    fn walk_names_the_data_store_but_not_a_spill() {
        let frame = |_: usize, x: &mut [u64; 32]| { x[31] = 0xffc0; };
        // add x8, x8, #1; str x8, [x0]; ldr x1, [x0]; stur x1, [x29, #-16]: x8 changes across the add. The store to
        // [x0] is not in the function's own frame, so the value is "read from 0x7000", whose writer is that store.
        let w = steps(&[0x91000508, 0xf9000008, 0xf9400001, 0xf81f03a1], |i, x| { frame(i, x); if i >= 1 { x[8] = 0x9001; } });
        assert_eq!(walk(&w, 3, 0x1_0000 - 16, 8), Ok(Walk::Mem { addr: 0x7000, at: 2 }));
        // The same through a spill slot in the frame: the walk goes through it to the computation.
        // add x8, x8, #1; str x8, [sp, #8]; ldr x1, [sp, #8]; stur x1, [x29, #-16]
        let w = steps(&[0x91000508, 0xf90007e8, 0xf94007e1, 0xf81f03a1], |i, x| { frame(i, x); if i >= 1 { x[8] = 0x9001; } });
        assert_eq!(walk(&w, 3, 0x1_0000 - 16, 8), Ok(Walk::Computed { at: 0 }));
    }
    #[test]
    fn the_size_that_holds_a_value() {
        assert_eq!(integer_size("1102", &[0x4e, 0x04, 0, 0, 0, 0, 0, 0]), Some((2, "u16")));
        assert_eq!(integer_size("-5", &[0xfb, 0xff, 0xff, 0xff]), Some((1, "i8")));
        assert_eq!(integer_size("300000", &[0xe0, 0x93, 0x04, 0, 0, 0, 0, 0]), Some((4, "u32")));
        assert_eq!(integer_size("1102", &[0x4f, 0x04, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(integer_size("-5", &[0xfa, 0, 0, 0]), None);
        assert_eq!(integer_size("0", &[0, 1]), Some((1, "u8")));
        assert_eq!(integer_size("5", &[]), None);
        assert_eq!(left_value("assertion `left == right` failed: m\nleft: 1102\nright: 1100").as_deref(), Some("1102"));
        assert_eq!(left_value("left: -7\nright: 1").as_deref(), Some("-7"));
        assert_eq!(left_value("left: \"a\"\nright: \"b\""), None);
        assert_eq!(left_value("left: 1.5"), None);
    }

    #[test]
    fn an_option_of_a_string_is_a_string() {
        for t in ["core::option::Option<&str>", "Option<alloc::string::String>", "&core::option::Option<&str>", "core::option::Option<&mut str>"] {
            assert!(is_str_type(t), "{t}");
        }
        for t in ["Option<u16>", "core::option::Option<&[u8]>", "Option<Option<&str>>"] { assert!(!is_str_type(t), "{t}"); }
        assert_eq!(quoted_value("left: Some(\"tru3\")\nright: Some(\"true\")", "left:"), Some(b"tru3".to_vec()));
        assert_eq!(quoted_value("left: None", "left:"), None);
        assert_eq!(quoted_value("left: Some(7)", "left:"), None);
    }

    #[test]
    fn missing_lines_says_how_to_get_them() {
        use std::path::Path;
        let none = "no line information at this address";
        assert_eq!(missing_lines(Path::new("/x/target/release/node"), none).as_deref(),
                   Some("node has no line information here: build it with debug = \"line-tables-only\" under [profile.release] in Cargo.toml, or set CARGO_PROFILE_RELEASE_DEBUG=line-tables-only for one run"));
        assert_eq!(missing_lines(Path::new("/x/target/debug/node"), none).as_deref(), Some("node has no line information here: build it with -g"));
        assert_eq!(missing_lines(Path::new("/x/releases/node"), none).as_deref(), Some("node has no line information here: build it with -g"));
        assert_eq!(missing_lines(Path::new("/x/target/release/node"), "the binary changed since the recording").as_deref(),
                   Some("node was rebuilt after this recording, so its lines are not known: record it again"));
        assert_eq!(missing_lines(Path::new("/x/node"), "atos timed out after 10 s"), None);
    }

    #[test]
    fn the_name_of_an_instantiation_carries_its_left_type() {
        let of = |args: &str| left_type_of_name(&format!("core::panicking::assert_failed::<{args}>"));
        assert_eq!(of("u64, u64").as_deref(), Some("u64"));
        assert_eq!(of("&str, &str").as_deref(), Some("&str"));
        assert_eq!(of("core::result::Result<u8, ()>, bool").as_deref(), Some("core::result::Result<u8, ()>"));
        assert_eq!(of("[u8; 4], (u8, u8)").as_deref(), Some("[u8; 4]"));
        assert_eq!(of("fn(u8, u8) -> u8, u8").as_deref(), Some("fn(u8, u8) -> u8"));
        assert_eq!(left_type_of_name("core::panicking::assert_failed"), None, "a legacy name has no types");
    }

    #[test]
    fn a_value_is_compared_with_what_the_message_shows_of_it() {
        assert_eq!(shows(&2.5f32.to_le_bytes(), "f32", "2.5"), Some(true));
        assert_eq!(shows(&201.5f32.to_le_bytes(), "f32", "2.5"), Some(false));
        assert_eq!(shows(&0.1f64.to_le_bytes(), "f64", "0.1"), Some(true));
        assert_eq!(shows(&(-0.0f64).to_le_bytes(), "f64", "0.0"), Some(false), "another value, though they are equal");
        assert_eq!(shows(&f64::NAN.to_le_bytes(), "f64", "NaN"), Some(true));
        assert_eq!(shows(&1.0f64.to_le_bytes(), "f64", "NaN"), Some(false));
        assert_eq!(shows(&f32::NEG_INFINITY.to_le_bytes(), "f32", "-inf"), Some(true));
        assert_eq!(shows(&[1], "bool", "true"), Some(true));
        assert_eq!(shows(&[5], "bool", "true"), Some(false), "no bool");
        assert_eq!(shows(&[0x61, 0, 0, 0], "char", "'z'"), Some(false));
        assert_eq!(shows(&200u16.to_le_bytes(), "u16", "200"), Some(true));
        assert_eq!(shows(&[0; 8], "&u64", "200"), None);
        assert_eq!(shows(&[], "u16", "200"), None);
    }

    #[test]
    fn an_unconfirmed_address_needs_a_message() {
        assert!(!confirms_left(None, |_| true));
        assert!(!confirms_left(Some("boom"), |_| true), "a message that shows no sides");
        assert!(confirms_left(Some("assertion\n  left: 201\n right: 200"), |shown| shown == "201"));
    }

    #[test]
    fn an_unconfirmed_address_needs_the_sides_to_differ() {
        for message in ["  left: 200\n right: 200", "  left: NaN\n right: NaN", "  left: \"a\"\n right: \"a\""] {
            assert!(!confirms_left(Some(message), |_| true), "{message}");
        }
        assert!(!confirms_left(Some("  left: 200"), |_| true), "one side");
        // The last lines are the assert's own: an earlier `right:` is the custom message's.
        assert!(!confirms_left(Some("right: 1\n  left: 2\n right: 2"), |_| true));
    }

    #[test]
    fn an_unconfirmed_address_needs_left_s_value_there() {
        assert!(!confirms_left(Some("  left: 201\n right: 200"), |_| false));
    }

    #[test]
    fn a_string_is_held_by_a_pointer_and_its_count() {
        let mut memory = vec![0u8; 0x100];
        let mut put = |at: usize, words: &[u64]| for (i, w) in words.iter().enumerate() { memory[at + 8 * i..at + 8 * i + 8].copy_from_slice(&w.to_le_bytes()); };
        put(0x08, &[0x80, 3]); // &str "abc"
        put(0x20, &[16, 0x80, 3]); // String: capacity, pointer, count
        put(0x40, &[0x08]); // &&str
        put(0x60, &[0x80, 4]); // &str "abcd", which begins as "abc" does
        memory[0x80..0x84].copy_from_slice(b"abcd");
        let mut read = |va: u64, len: usize| memory.get(va as usize..).map_or(Vec::new(), |m| m[..len.min(m.len())].to_vec());
        for at in [0x08, 0x20, 0x40] { assert!(holds_string(&mut read, at, b"abc"), "{at:#x}"); }
        assert!(!holds_string(&mut read, 0x60, b"abc"), "another string that begins the same");
        assert!(!holds_string(&mut read, 0x08, b""), "the empty string is held anywhere");
        assert!(!holds_string(&mut read, 0x1000, b"abc"), "nothing readable");
    }

    #[test]
    fn the_left_side_a_message_shows() {
        assert_eq!(shown_left("custom left: 1\n  left: 2\nassertion\n  left: 201\n right: 200"), Some("201"));
        assert_eq!(shown_left("boom"), None);
    }

    #[test]
    fn a_copy_in_a_program_without_lines_is_named_by_its_function() {
        let frame = |function: &str, library: bool| {
            let mut v = vec![("function", J::Str(function.into())), ("file", J::Null), ("line", J::Null)];
            if library { v.push(("library", J::Str("libsystem_platform.dylib".into()))); }
            J::Obj(v)
        };
        let store = |note: Option<&str>| {
            let mut v = vec![("found", J::Bool(true)), ("kind", J::Str("store".into())), ("function", J::Str("_platform_memmove".into())),
                ("library", J::Str("libsystem_platform.dylib".into())), ("thread", J::UInt(0)), ("position", J::Arr(vec![J::UInt(1), J::UInt(2)])),
                ("frames", J::Arr(vec![frame("_platform_memmove", true), frame("alloc::string::String::push_str", false), frame("p::serve", false)]))];
            if let Some(n) = note { v.push(("source_note", J::Str(n.into()))); }
            J::Obj(v)
        };
        for note in [crate::source::NO_LINE, crate::source::REBUILT] {
            let c = own_copy(&store(Some(note))).expect("named");
            assert_eq!(get_str(&c, "function"), Some("p::serve"), "{note}");
        }
        assert!(own_copy(&store(None)).is_none(), "a program that has lines: a frame without one is not named");
    }
}
