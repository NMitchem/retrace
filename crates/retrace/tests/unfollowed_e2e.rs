//! M67: `explain` on a value whose past holds something it does not follow. It ends there, and names no line that the value was not in: an answer over a
//! trace that did not finish named such lines, and was taken back. The programs are the modes of `retrace-guest/rs/unfollowed.rs`.
//!
//! Each row says what is printed after the line that says what left is, and is held to it by three things: the lines of the program that are named, which
//! are all of them and in this order; the last thing said; and the steps in `origin`, of which there are none where the value was not followed.
mod util;

const NOT_FOLLOWED: &str = "retrace:   could not follow it further: it came from an instruction retrace does not follow, at ";
const MAY_NOT_BE: &str = "it may have come from an instruction retrace does not follow";
const NOT_WRITTEN: &str = "retrace:   no earlier write to it: it holds what it held when the program started";

/// The line of the fixture that has the comment `marker`.
fn marker_line(marker: &str) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/unfollowed.rs")).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.ends_with(&format!("// {marker}"))).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{marker} is on lines {found:?}") };
    line as u64
}

/// What `explain` says of the failing assert of `mode` after the line that says what left is, the lines of the program it names there, and `origin`.
fn explained(mode: &str) -> (Vec<String>, Vec<u64>, serde_json::Value) {
    let (run, trace) = util::record_dynamic_args(retrace_guest::UNFOLLOWED, &[mode]);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let debug = |extra: &[&str]| {
        let mut args = vec!["debug", trace.to_str().unwrap()];
        args.extend_from_slice(extra);
        let r = util::run_bounded(util::bin(), &args, &[], 300);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        String::from_utf8_lossy(&r.stdout).into_owned()
    };
    let text = debug(&["--script", "explain"]);
    let json: serde_json::Value = serde_json::from_str(debug(&["--json", "--script", "explain"]).lines().next().unwrap()).unwrap();
    std::fs::remove_file(&trace).unwrap();
    let said: Vec<String> = text.lines().skip_while(|l| !l.starts_with("retrace:   left is ")).skip(1).filter(|l| !l.starts_with("retrace:   ask: ")).map(String::from).collect();
    assert!(!said.is_empty(), "nothing was said:\n{text}");
    let named = said.iter().flat_map(|l| l.split("unfollowed.rs:").skip(1))
        .map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect();
    let origin = json["panics"][0]["operand"]["origin"].clone();
    assert!(origin.is_object(), "{json}");
    (said, named, origin)
}

fn marker_lines(markers: &[&str]) -> Vec<u64> { markers.iter().map(|m| marker_line(m)).collect() }

/// `explain` on the failing assert of `mode`: it names the lines of `markers` and no other, and the last thing it says starts with `end`, which names the
/// last of them where it is a stop at a line. Returns `origin`.
fn ends_honestly(mode: &str, markers: &[&str], end: &str) -> serde_json::Value {
    let (said, named, origin) = explained(mode);
    assert_eq!(named, marker_lines(markers), "the lines of {markers:?}: {said:#?}");
    let last = said.last().unwrap();
    assert!(last.starts_with(end), "the last thing said is {end:?}: {said:#?}");
    if end == NOT_FOLLOWED { assert!(last.ends_with(&format!("unfollowed.rs:{}", marker_line(markers.last().unwrap()))), "{said:#?}"); }
    assert!(origin["steps"].as_array().is_none_or(Vec::is_empty), "no step was followed: {origin}");
    origin
}

/// The count was right, and `n + 3` made it wrong. Printed before anything answered over an unfinished trace, and now:
///   left was computed in unfollowed::drifted at unfollowed.rs:DRIFTED
///   could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:COUNTED
/// What was taken back said `49 was computed from 47, the value the assert expected, at unfollowed.rs:DRIFTED`, where it was computed from 50.
#[test]
fn a_number_that_was_counted_is_not_said_to_be_made_wrong_by_the_last_line_that_changed_it() {
    ends_honestly("drifted", &["DRIFTED", "COUNTED"], NOT_FOLLOWED);
}

/// The count is multiplied by what a loop in another function made. Printed before and now:
///   left was computed in unfollowed::beside at unfollowed.rs:PRODUCT
///   could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:ONE
/// What was taken back said `49 was computed from 1 at unfollowed.rs:PRICE`, `in unfollowed::price`, where the 1 never was.
#[test]
fn a_function_that_made_what_the_number_was_multiplied_by_is_not_named() {
    ends_honestly("beside", &["PRODUCT", "ONE"], NOT_FOLLOWED);
}

/// A count in a text. Printed before and now:
///   copied by unfollowed::ones at unfollowed.rs:ONESTEXT
///   left came from ... (read in <u32 as core::fmt::Display>::fmt)
///   no earlier write to it: it holds what it held when the program started
#[test]
fn a_counted_number_that_was_written_as_text_ends_at_the_table_of_digits() {
    ends_honestly("ones", &["ONESTEXT"], NOT_WRITTEN);
}

/// Beside the number, an instruction wrote one lane of a vector register. It was taken for a longer store that may have written the number, and the text was
/// not followed to it. Printed now, after what is printed for `ones` with the line LANETEXT:
///   49 was written as text in <u32 as core::fmt::Display>::fmt, called from unfollowed::lane at unfollowed.rs:LANETEXT
///   49 is a constant in the code of unfollowed::main
/// What was taken back went on to `could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:LANE`, where the
/// number never was.
#[test]
fn a_store_beside_the_number_is_passed_by_on_the_way_from_its_text() {
    let (said, named, origin) = explained("lane");
    assert_eq!(named, marker_lines(&["LANETEXT", "LANETEXT"]), "{said:#?}");
    assert!(said.iter().any(|l| l == "retrace:   49 is a constant in the code of unfollowed::main"), "{said:#?}");
    assert_eq!(origin["steps"].as_array().unwrap().iter().map(|s| (s["kind"].as_str().unwrap(), s["value"].as_str().unwrap())).collect::<Vec<_>>(),
               [("formatted", "49"), ("constant", "49")], "{origin}");
}

/// The same store beside a number that is not written as text. Printed now:
///   left was computed in unfollowed::below at unfollowed.rs:ONEMORE
///   49 was computed from 48, the value the assert expected, at unfollowed.rs:ONEMORE
/// Before, the second line was `could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:BELOW`.
#[test]
fn a_store_beside_the_number_is_passed_by_on_the_way_to_what_it_was_computed_from() {
    let (said, named, origin) = explained("below");
    assert_eq!(named, marker_lines(&["ONEMORE", "ONEMORE"]), "{said:#?}");
    assert!(said.iter().any(|l| l.starts_with("retrace:   49 was computed from 48, the value the assert expected, at ")), "{said:#?}");
    let steps = origin["steps"].as_array().unwrap();
    assert_eq!(steps.iter().map(|s| (&s["kind"], &s["inputs"][0]["value"], &s["inputs"][0]["expected"])).collect::<Vec<_>>(), [(&"computed".into(), &"48".into(), &true.into())], "{origin}");
    assert!(origin["stopped"].is_null() && origin["stopped_at"].is_null(), "{origin}");
}

/// An instruction that puts a 7 in the field where it holds 0, and keeps no word of whether it did, may have made the number or not. Printed now:
///   left was computed in unfollowed::swapped at unfollowed.rs:PLUS
///   could not follow it further: it may have come from an instruction retrace does not follow
/// Before, the stop was `it came from an instruction retrace does not follow, at unfollowed.rs:SWAP`, and the field had held 48 since KEPT.
#[test]
fn a_store_that_may_not_have_been_made_is_not_named() {
    let origin = ends_honestly("swapped", &["PLUS"], &format!("retrace:   could not follow it further: {MAY_NOT_BE}"));
    assert_eq!((&origin["stopped"], &origin["stopped_at"]), (&MAY_NOT_BE.into(), &serde_json::Value::Null), "{origin}");
}

/// Four digits of the string of all ten are copied. Printed before and now:
///   copied by unfollowed::part at unfollowed.rs:COPIED
///   left came from ... (read in _platform_memmove)
///   no earlier write to it: it holds what it held when the program started
/// What was taken back added `the code that wrote the number as text is not one retrace follows`, and no number was written.
#[test]
fn a_part_of_a_string_of_digits_that_was_copied_is_no_number_that_was_written() {
    ends_honestly("part", &["COPIED"], NOT_WRITTEN);
}
