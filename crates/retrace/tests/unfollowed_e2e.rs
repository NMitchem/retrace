//! M67: `explain` on a text whose past holds something it does not follow. What it did follow is said, and then where and why it stopped: it never ends
//! at a table of digits without a word. The programs are the modes of `retrace-guest/rs/unfollowed.rs`.
//!
//! - A number that an instruction nobody follows made (a count of bits) is named as the number that was written as text, with the arithmetic done on it
//!   since, and the chase stops at that instruction's line.
mod util;

const STOP: &str = "retrace:   could not follow it further: ";
const NOT_FOLLOWED: &str = "it came from an instruction retrace does not follow, at ";

/// The line of the fixture that has the comment `marker`.
fn marker_line(marker: &str) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/unfollowed.rs")).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.ends_with(&format!("// {marker}"))).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{marker} is on lines {found:?}") };
    line as u64
}

/// The text lines and `origin` of `explain` on the failing assert of `mode`.
struct Answer { text: Vec<String>, origin: serde_json::Value }

fn explained(mode: &str) -> Answer {
    let (run, trace) = util::record_dynamic_args(retrace_guest::UNFOLLOWED, &[mode]);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let debug = |extra: &[&str]| {
        let mut args = vec!["debug", trace.to_str().unwrap()];
        args.extend_from_slice(extra);
        let r = util::run_bounded(util::bin(), &args, &[], 300);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        String::from_utf8_lossy(&r.stdout).into_owned()
    };
    let text = debug(&["--script", "explain"]).lines().map(str::to_string).collect();
    let json: serde_json::Value = serde_json::from_str(debug(&["--json", "--script", "explain"]).lines().next().unwrap()).unwrap();
    std::fs::remove_file(&trace).unwrap();
    Answer { text, origin: json["panics"][0]["operand"]["origin"].clone() }
}

impl Answer {
    fn kinds(&self) -> Vec<&str> { self.origin["steps"].as_array().map(|v| v.iter().map(|s| s["kind"].as_str().unwrap()).collect()).unwrap_or_default() }

    /// Where the line that starts with `said` is, which is the only one, and it ends with the line of `marker`.
    fn at_line(&self, said: &str, marker: &str) -> usize {
        let found: Vec<usize> = (0..self.text.len()).filter(|&i| self.text[i].starts_with(said)).collect();
        let &[at] = found.as_slice() else { panic!("{said:?} is said once:\n{}", self.text.join("\n")) };
        assert!(self.text[at].ends_with(&format!("unfollowed.rs:{}", marker_line(marker))), "the line of {marker}, {}:\n{}", marker_line(marker), self.text.join("\n"));
        at
    }
}

#[test]
fn a_number_made_by_an_instruction_nobody_follows_is_named_and_so_is_what_was_added_to_it() {
    let a = explained("ones");
    let text = a.text.join("\n");
    assert_eq!(a.kinds(), ["formatted", "computed"], "{text}");
    let written = a.at_line("retrace:   49 was written as text in <u32 as core::fmt::Display>::fmt, called from unfollowed::ones at ", "ONESTEXT");
    let added = a.at_line("retrace:   49 was computed from 48 at ", "PLUSONE");
    let stopped = a.at_line(&format!("{STOP}{NOT_FOLLOWED}"), "ONES");
    assert!(written < added && added < stopped, "{text}");
    assert_eq!((a.origin["stopped_at"]["line"].as_u64(), a.origin["last_write"]["line"].as_u64()), (Some(marker_line("ONES")), Some(marker_line("ONES"))), "{}", a.origin);
}

#[test]
fn a_number_written_as_it_was_made_stops_where_it_was_made() {
    let a = explained("bare");
    let text = a.text.join("\n");
    assert_eq!(a.kinds(), ["formatted"], "{text}");
    let written = a.at_line("retrace:   48 was written as text in <u32 as core::fmt::Display>::fmt, called from unfollowed::bare at ", "BARETEXT");
    assert_eq!(a.at_line(&format!("{STOP}{NOT_FOLLOWED}"), "BARE"), written + 1, "{text}");
    assert_eq!(a.origin["stopped_at"]["line"].as_u64(), Some(marker_line("BARE")), "{}", a.origin);
}
