//! M70: in optimised code a function that was put into its caller is named by its own name and line, in `explain`, `last-write`, `bt` and `where`,
//! where `atos` without `-i` gives the name and line of the function that has the instruction: here the standard library's, into which the thread's
//! body was put, as a test's body is put into `FnOnce::call_once`. Code that is not optimised is told as before. The guest is `rs/inlined.rs`.
mod util;

fn line_of(marker: &str) -> u64 {
    let src = include_str!("../../retrace-guest/rs/inlined.rs");
    let end = format!("// {marker}");
    1 + src.lines().position(|l| l.ends_with(&end)).unwrap_or_else(|| panic!("no {end}")) as u64
}

fn debug(trace: &str, args: &[&str]) -> String {
    let all = [&["debug", trace], args].concat();
    let r = util::run_bounded(util::bin(), &all, &[], 300);
    assert_eq!(r.code, Some(0), "{args:?}: {}", r.stderr);
    String::from_utf8(r.stdout).unwrap()
}

fn json(trace: &str, script: &str) -> Vec<serde_json::Value> {
    debug(trace, &["--json", "--script", script]).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// The recording of the guest's failing assert, and the addresses of the two totals.
fn record(guest: &str) -> (String, u64, u64) {
    let (rec, trace) = util::record_dynamic(guest);
    assert_eq!(rec.code, 101, "record: {}", rec.stderr);
    let at = rec.stdout.split(|&b| b == b'\n').find_map(|l| std::str::from_utf8(l).ok()?.strip_prefix("total at ")).unwrap();
    let mut at = at.split(' ').map(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).unwrap());
    (trace.to_str().unwrap().to_string(), at.next().unwrap(), at.next().unwrap())
}

fn named(j: &serde_json::Value) -> (&str, u64) {
    (j["function"].as_str().unwrap_or(""), j["line"].as_u64().unwrap_or(0))
}

#[test]
fn an_inlined_function_has_its_own_name_and_line() {
    let (trace, total, _) = record(retrace_guest::INLINED_O);

    // A store, its backtrace, and the panic's.
    let script = format!("continue; last-write {total:#x} 8; where");
    let out = json(&trace, &format!("break rust_panic; {script}"));
    let panic = out[1]["frames"].clone();
    let lw = &out[out.len() - 2];
    let here = &out[out.len() - 1];
    let charge = ("inlined::charge", line_of("CHARGE"));
    for of in [lw, &lw["frames"][0], here] {
        assert_eq!(named(of), charge, "{of:#}");
        assert!(of["offset"].is_null(), "the offset is into another function: {of:#}");
        assert!(of["inlined_into"].as_str().is_some_and(|f| f.contains("__rust_begin_short_backtrace")), "{of:#}");
    }
    // The body of the thread, by its own name, at the assert.
    let frames = json(&trace, "summary");
    let frames = frames[0]["panics"][0]["frames"].as_array().unwrap_or_else(|| panic!("{panic:#}")).clone();
    let body = frames.iter().find(|f| named(f) == ("inlined::main::{{closure}}", line_of("ASSERT")));
    assert!(body.is_some(), "{frames:#?}");

    // The same in text, and what `explain` says of the calculation and the copy.
    let text = debug(&trace, &["--script", &format!("break rust_panic; {script}")]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.iter().any(|l| l.starts_with("last write to ") && l.contains(" in inlined::charge at ") && l.contains(&format!("inlined.rs:{}", line_of("CHARGE")))), "{text}");
    let explain = debug(&trace, &["--script", "explain"]);
    assert!(explain.lines().any(|l| l.contains("last write: inlined::keep at ") && l.contains(&format!("inlined.rs:{}", line_of("KEEP")))), "{explain}");
    assert!(explain.lines().any(|l| l.contains(" was computed from ") && l.contains(&format!("inlined.rs:{}", line_of("CHARGE")))), "{explain}");
    assert!(explain.contains("in inlined::charge on thread "), "{explain}");
    assert!(!explain.contains("__rust_begin_short_backtrace at "), "{explain}");
}

#[test]
fn code_that_is_not_optimised_is_told_as_before() {
    let (trace, total, _) = record(retrace_guest::INLINED);
    let out = debug(&trace, &["--json", "--script", &format!("last-write {total:#x} 8; summary; explain")]);
    assert!(!out.contains("inlined_into"), "{out}");
}
