// M64: std::fs::copy(src, dst) onto an EXISTING dst, which falls back to fcopyfile(COPYFILE_ALL).
use std::io::Write;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n = std::fs::copy(&a[1], &a[2]).unwrap();
    let s = std::fs::read_to_string(&a[2]).unwrap();
    let mut out = std::io::stdout();
    writeln!(out, "copied={n} dst={s:?}").unwrap();
}
