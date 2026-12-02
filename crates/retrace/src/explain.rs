//! `explain`: the pure parts. Which frame is the program's own, how big an operand of a primitive type is, how its
//! bytes read, and what lldb says an `assert_failed` instantiation's `left` is. The command itself, which needs the
//! debugger's cursor, is `Exec::cmd_explain` in `debug.rs`.

use crate::json::J;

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
    let Some(name) = get_str(frame, "function") else { return false };
    // A name may print with a leading `<`, as in `<std::...>::f`, and a C symbol with one more underscore.
    let name = name.trim_start_matches('<');
    let bare = name.strip_prefix('_').unwrap_or(name);
    !RUNTIME.iter().any(|p| name.starts_with(p) || bare.starts_with(p))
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

/// The panic messages libtest printed, one block per `panicked at` line, in order: that line's text after the
/// location, and the lines that follow it up to a blank line or the next block.
pub fn panic_messages(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    for l in text.lines() {
        if l.contains("panicked at ") {
            if let Some(c) = cur.take() { out.push(c.join("\n")); }
            cur = Some(Vec::new());
        } else if let Some(c) = cur.as_mut() {
            if l.trim().is_empty() || l.starts_with("note:") || l.starts_with("stack backtrace") { out.push(std::mem::take(c).join("\n")); cur = None; }
            else { c.push(l.trim()); }
        }
    }
    if let Some(c) = cur { out.push(c.join("\n")); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
