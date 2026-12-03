//! M58 B1: a minimal JSON writer for `retrace debug --json`. Compact, keys in insertion order,
//! strings escaped per RFC 8259. The caller makes non-UTF-8 lossy before it gets here.

#[allow(dead_code)] // Int is used by later M58 tasks
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(&'static str, J)>),
}

/// An address is a lowercase hex string in JSON.
pub fn hex(v: u64) -> J { J::Str(format!("{v:#x}")) }

fn esc(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

impl J {
    pub fn render(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }

    fn write(&self, o: &mut String) {
        match self {
            J::Null => o.push_str("null"),
            J::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            J::Int(i) => o.push_str(&i.to_string()),
            J::UInt(u) => o.push_str(&u.to_string()),
            J::Str(s) => esc(s, o),
            J::Arr(v) => {
                o.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 { o.push(','); }
                    x.write(o);
                }
                o.push(']');
            }
            J::Obj(v) => {
                o.push('{');
                for (i, (k, x)) in v.iter().enumerate() {
                    if i > 0 { o.push(','); }
                    esc(k, o);
                    o.push(':');
                    x.write(o);
                }
                o.push('}');
            }
        }
    }
}

/// Parse one JSON value (what `retrace debug --json` prints: no floats). `None` for anything else. An object's keys
/// are leaked to get `J`'s `'static` names: the reader is a one-shot CLI and a summary has a few dozen distinct keys.
pub fn parse(s: &str) -> Option<J> {
    let b = s.as_bytes();
    let mut i = 0;
    let v = value(b, &mut i)?;
    ws(b, &mut i);
    (i == b.len()).then_some(v)
}

fn ws(b: &[u8], i: &mut usize) { while b.get(*i).is_some_and(u8::is_ascii_whitespace) { *i += 1; } }

fn eat(b: &[u8], i: &mut usize, lit: &str) -> Option<()> {
    b[*i..].starts_with(lit.as_bytes()).then(|| *i += lit.len())
}

fn value(b: &[u8], i: &mut usize) -> Option<J> {
    ws(b, i);
    match *b.get(*i)? {
        b'n' => eat(b, i, "null").map(|()| J::Null),
        b't' => eat(b, i, "true").map(|()| J::Bool(true)),
        b'f' => eat(b, i, "false").map(|()| J::Bool(false)),
        b'"' => string(b, i).map(J::Str),
        b'[' => {
            *i += 1;
            let mut v = Vec::new();
            ws(b, i);
            if b.get(*i) == Some(&b']') { *i += 1; return Some(J::Arr(v)); }
            loop {
                v.push(value(b, i)?);
                ws(b, i);
                match *b.get(*i)? { b',' => *i += 1, b']' => { *i += 1; return Some(J::Arr(v)); } _ => return None }
            }
        }
        b'{' => {
            *i += 1;
            let mut v: Vec<(&'static str, J)> = Vec::new();
            ws(b, i);
            if b.get(*i) == Some(&b'}') { *i += 1; return Some(J::Obj(v)); }
            loop {
                ws(b, i);
                let k = string(b, i)?;
                ws(b, i);
                eat(b, i, ":")?;
                v.push((Box::leak(k.into_boxed_str()), value(b, i)?));
                ws(b, i);
                match *b.get(*i)? { b',' => *i += 1, b'}' => { *i += 1; return Some(J::Obj(v)); } _ => return None }
            }
        }
        _ => {
            let start = *i;
            while b.get(*i).is_some_and(|c| c.is_ascii_digit() || *c == b'-') { *i += 1; }
            let t = std::str::from_utf8(&b[start..*i]).ok()?;
            t.parse::<u64>().map(J::UInt).or_else(|_| t.parse::<i64>().map(J::Int)).ok()
        }
    }
}

fn string(b: &[u8], i: &mut usize) -> Option<String> {
    eat(b, i, "\"")?;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        match c {
            b'"' => return String::from_utf8(out).ok(),
            b'\\' => {
                let e = *b.get(*i)?;
                *i += 1;
                match e {
                    b'n' => out.push(b'\n'), b't' => out.push(b'\t'), b'r' => out.push(b'\r'),
                    b'b' => out.push(8), b'f' => out.push(12),
                    b'"' | b'\\' | b'/' => out.push(e),
                    b'u' => {
                        let h = std::str::from_utf8(b.get(*i..*i + 4)?).ok()?;
                        *i += 4;
                        let ch = char::from_u32(u32::from_str_radix(h, 16).ok()?)?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    _ => return None,
                }
            }
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_quotes_backslashes_and_controls() {
        assert_eq!(J::Str("a\"b\\c\n\u{1}".into()).render(), r#""a\"b\\c\n\u0001""#);
    }

    #[test]
    fn objects_keep_insertion_order() {
        let o = J::Obj(vec![("z", J::Int(-1)), ("a", J::Arr(vec![J::Null, J::Bool(true), J::UInt(7)]))]);
        assert_eq!(o.render(), r#"{"z":-1,"a":[null,true,7]}"#);
    }

    #[test]
    fn hex_is_lowercase_0x() {
        assert_eq!(hex(0xabcdef).render(), "\"0xabcdef\"");
        assert_eq!(hex(0).render(), "\"0x0\"");
    }

    #[test]
    fn parse_reads_what_render_writes() {
        let o = J::Obj(vec![("z", J::Int(-1)), ("a", J::Arr(vec![J::Null, J::Bool(true), J::UInt(7), J::Str("q\"\\\n\u{1}é".into())])), ("e", J::Obj(vec![]))]);
        assert_eq!(parse(&o.render()), Some(o));
        assert_eq!(parse(" [ 1 , 2 ] "), Some(J::Arr(vec![J::UInt(1), J::UInt(2)])));
        assert_eq!(parse("{\"a\":1} x"), None);
        assert_eq!(parse("{\"a\""), None);
    }
}
