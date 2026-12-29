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
fn marker_line(marker: &str) -> u64 { line_with(marker, |l| l.ends_with(&format!("// {marker}"))) }

/// The line of the fixture's assert for `mode`.
fn assert_line(mode: &str) -> u64 { line_with(mode, |l| l.trim_start().starts_with(&format!("\"{mode}\" => assert_eq!("))) }

fn line_with(what: &str, is: impl Fn(&str) -> bool) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/unfollowed.rs")).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| is(l)).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{what} is on lines {found:?}") };
    line as u64
}

/// The lines of the program that `said` names.
fn lines_of(said: &str) -> Vec<u64> {
    said.split("unfollowed.rs:").skip(1).map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect()
}

/// What `explain` says of the failing assert of `mode` after the line that says what left is, the lines of the program it names there, and `origin`.
fn explained(mode: &str) -> (Vec<String>, Vec<u64>, serde_json::Value) { explained_in(retrace_guest::UNFOLLOWED, mode) }

/// The same of the build `program` of the fixture.
fn explained_in(program: &str, mode: &str) -> (Vec<String>, Vec<u64>, serde_json::Value) {
    let (run, trace) = util::record_dynamic_args(program, &[mode]);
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
    let text: Vec<String> = text.lines().map(String::from).collect();
    util::optimised_lines_are_near(program, &text, &json["panics"]);
    let text = util::read_as_at(text).join("\n");
    let said: Vec<String> = text.lines().skip_while(|l| !l.starts_with("retrace:   left is ")).skip(1).filter(|l| !l.starts_with("retrace:   ask: ")).map(String::from).collect();
    assert!(!said.is_empty(), "nothing was said:\n{text}");
    let named = said.iter().flat_map(|l| lines_of(l)).collect();
    let mut origin = json["panics"][0]["operand"]["origin"].clone();
    util::without_as_one_number(&mut origin);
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

/// What each build says of `mode`: `check` gets what was said and `origin`. The lines of `markers` are named and no other. The optimised build says first that
/// the number was last written in `main`, for the assert.
fn in_both_builds(mode: &str, markers: &[&str], check: impl Fn(&[String], &serde_json::Value)) {
    for (program, before) in [(retrace_guest::UNFOLLOWED, vec![]), (retrace_guest::UNFOLLOWED_O, vec![assert_line(mode)])] {
        let (said, named, origin) = explained_in(program, mode);
        assert_eq!(named, [before, marker_lines(markers)].concat(), "{program}: the lines of {markers:?}: {said:#?}");
        check(&said, &origin);
    }
}

/// One was added to 48 in one step, and that is all that is said of how 49 was made. Both are constants of the program's, which an optimised build doesn't list.
fn one_was_added(said: &[String], origin: &serde_json::Value) {
    let optimised = said.iter().any(|l| l.starts_with("retrace:   last write: "));
    let from = if optimised { "constants in the code at " } else { "48" };
    assert!(said.iter().any(|l| l.starts_with(&format!("retrace:   49 was computed from {from}"))), "{said:#?}");
    let steps: Vec<_> = origin["steps"].as_array().unwrap().iter().map(|s| (&s["kind"], &s["inputs"][0]["value"], s["unlisted_constants"] == true)).collect();
    assert_eq!(steps, [(&"computed".into(), &if optimised { serde_json::Value::Null } else { "48".into() }, optimised)], "{origin}");
    assert!(origin["stopped"].is_null() && origin["stopped_at"].is_null(), "{origin}");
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
    assert_eq!(named, marker_lines(&["LANETEXT", "LANETEXT", "LANEFROM"]), "{said:#?}");
    assert!(said.iter().any(|l| l.starts_with("retrace:   49 is a constant in the code of unfollowed::main at ")), "{said:#?}");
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

/// The struct that holds the number is copied through a vector register, and between the load and the store an instruction writes something else: the general
/// register of the same number, a lane of the register before it, another lane of the same register. Printed now, of the first:
///   left was computed in unfollowed::converted at unfollowed.rs:MADE
///   49 was computed from 48, the value the assert expected, at unfollowed.rs:MADE
/// Before, the first of the two was at unfollowed.rs:CONVERTED, where the number was copied and nothing was computed.
#[test]
fn a_copy_through_a_vector_register_is_not_where_the_number_was_computed() {
    in_both_builds("converted", &["MADE", "MADE"], one_was_added);
    in_both_builds("filled", &["SET", "SET"], one_was_added);
    in_both_builds("replaced", &["WHOLE", "WHOLE"], one_was_added);
}

/// A `compare_exchange` that finds another number than it asks for writes nothing. Printed now:
///   left was computed in unfollowed::refused at unfollowed.rs:ADDED
///   49 was computed from 48, the value the assert expected, at unfollowed.rs:ADDED
/// Before a stop named an instruction only when it wrote the value, the build with `cas` went on to
/// `could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:REFUSED`.
#[test]
fn an_exchange_that_was_refused_is_not_where_the_number_came_from() {
    in_both_builds("refused", &["ADDED", "ADDED"], one_was_added);
}

/// One that finds the number it asks for wrote the other there, and is named:
///   left was computed in unfollowed::exchanged at unfollowed.rs:AFTER
///   could not follow it further: it came from an instruction retrace does not follow, at unfollowed.rs:EXCHANGED
#[test]
fn an_exchange_that_was_made_is_where_the_number_came_from() {
    in_both_builds("exchanged", &["AFTER", "EXCHANGED"], |said, origin| {
        let at = format!("unfollowed.rs:{}", marker_line("EXCHANGED"));
        assert!(said.last().is_some_and(|l| l.starts_with(NOT_FOLLOWED) && l.ends_with(&at)), "{said:#?}");
        assert!(origin["steps"].as_array().is_none_or(Vec::is_empty), "no step was followed: {origin}");
    });
}

/// The entry of a table of statuses was found by two numbers that are both 201, and where the second was made is not known. Printed now, of `mixed`:
///   copied by unfollowed::mixed at unfollowed.rs:MIXED
///   left came from ... (read in _platform_memmove)
///   no earlier write to it: it holds what it held when the program started
///   '1' was read from a table in the code of unfollowed::mixed
/// Before, the last was `201 was written as text` and then `201 was computed from 200, the value the assert expected, at unfollowed.rs:HALF`, though the index
/// came from the other number too.
#[test]
fn a_text_that_two_numbers_found_is_of_neither_where_one_is_not_known() {
    for program in [retrace_guest::UNFOLLOWED, retrace_guest::UNFOLLOWED_O] {
        for mode in ["mixed", "mixedback"] {
            let (said, mut named, origin) = explained_in(program, mode);
            // The optimised build copies the text in `mixed` itself, so the line is said of the read as well.
            named.dedup();
            assert_eq!(named, marker_lines(&["MIXED"]), "{program}, {mode}: {said:#?}");
            assert!(said.iter().any(|l| l.starts_with("retrace:   '1' was read from a table in the code of ")), "{said:#?}");
            assert_eq!(origin["steps"].as_array().unwrap().iter().map(|s| &s["kind"]).collect::<Vec<_>>(), ["table"], "{program}, {mode}: {origin}");
        }
    }
}

/// Two numbers were copied in one register, and a move of its lower half made the upper one 0. Printed now, by the build without optimisation:
///   left was computed in unfollowed::low at unfollowed.rs:LOW
///   0 is a constant in the code of unfollowed::low
/// Before, the move was taken to copy the whole register, and the 0 was said to come from the memory that the 5 was in, last written at unfollowed.rs:FIVE
/// with `value after: 5`. The optimised build has no such move.
#[test]
fn the_zeros_above_a_narrower_move_are_not_the_number_that_was_there() {
    let (said, named, origin) = explained("low");
    assert_eq!(named, marker_lines(&["LOW"]), "{said:#?}");
    assert!(said.iter().any(|l| l == "retrace:   0 is a constant in the code of unfollowed::low"), "{said:#?}");
    assert_eq!(origin["steps"].as_array().unwrap().iter().map(|s| (&s["kind"], &s["value"])).collect::<Vec<_>>(), [(&"constant".into(), &"0".into())], "{origin}");
}

/// What is said of `mode` in both builds: the lines of the program that are named, those of the build without optimisation and those of the other, which come
/// after the assert's. A line said twice in a row is here once.
fn named_by_build(mode: &str, plain: &[&str], optimised: &[&str]) -> [(Vec<String>, serde_json::Value); 2] {
    [(retrace_guest::UNFOLLOWED, plain, vec![]), (retrace_guest::UNFOLLOWED_O, optimised, vec![assert_line(mode)])].map(|(program, markers, before)| {
        let (said, mut named, origin) = explained_in(program, mode);
        named.dedup();
        assert_eq!(named, [before, marker_lines(markers)].concat(), "{program}: the lines of {markers:?}: {said:#?}");
        (said, origin)
    })
}

/// A number is made in one function, and widened in another for a struct. Printed now by the optimised build, of the first:
///   last write: unfollowed::main at unfollowed.rs:<the assert>
///     computed in unfollowed::total at unfollowed.rs:SUMMED
///   7 was computed from 4 values at unfollowed.rs:SUMMED:
/// Before, the second line was `computed in unfollowed::widened at unfollowed.rs:WIDENED`; of a number below zero, in both builds, so was the third.
#[test]
fn a_number_that_was_widened_was_not_computed_there() {
    // Without optimisation the 0 that the sum began with is listed with the line that wrote it.
    named_by_build("widened", &["SUMMED", "ZEROSUM"], &["SUMMED"]);
    named_by_build("signed", &["TAKEN", "ZERODIFF"], &["TAKEN"]);
    // A field that was loaded and widened. The build without optimisation names the read at WIDER, and always did.
    let (said, named, _) = explained_in(retrace_guest::UNFOLLOWED_O, "field");
    assert_eq!(named, [vec![assert_line("field")], marker_lines(&["FIELD", "FIELD"])].concat(), "{said:#?}");
}

/// A number that a cast to 32 bits left as it was. Before, the optimised build's answer had `computed in unfollowed::cut at unfollowed.rs:CUT`.
#[test]
fn a_cast_that_lost_nothing_computed_nothing() {
    for (said, _) in named_by_build("cut", &[], &[]) { assert!(said.iter().any(|l| l == "retrace:   77 is a constant in the code of unfollowed::main"), "{said:#?}"); }
}

/// A line makes another number of a product, and leaves its lowest byte as it was, or its lowest two. The build without optimisation doesn't say what type the
/// number has, so only those are followed, and the line was passed by: `left was computed in unfollowed::produce at unfollowed.rs:PRODUCED`, which never had a 52.
#[test]
fn a_line_that_changed_what_lies_above_the_followed_bytes_made_the_number() {
    let (plain, optimised) = (retrace_guest::UNFOLLOWED, retrace_guest::UNFOLLOWED_O);
    // Two are not here: `masked` without optimisation, which loads one byte of the product and has no step that changes it, and `mapped` with it, whose vector
    // instructions are not followed.
    for (program, mode, marker) in [
        (plain, "cast", "CAST"), (plain, "flipped", "FLIPPED"), (plain, "unset", "UNSET"), (plain, "less", "LESS"), (plain, "mapped", "MAPPED"),
        (optimised, "cast", "CAST"), (optimised, "masked", "MASKED"), (optimised, "flipped", "FLIPPED"), (optimised, "unset", "UNSET"), (optimised, "less", "LESS"),
    ] {
        let (said, _, _) = explained_in(program, mode);
        // The function that computed it, or for `mapped`, where that is one of the library's, the one that called it.
        let at = said.iter().position(|l| l.starts_with("retrace:     computed in ") || l.starts_with("retrace:   left was computed in ")).unwrap_or_else(|| panic!("{program} {mode}: {said:#?}"));
        assert_eq!(said[at..].iter().flat_map(|l| lines_of(l)).next(), Some(marker_line(marker)), "{program} {mode}, {marker}: {said:#?}");
        // What it was computed from, or is a part of, is said of the same step. The optimised build has the product and the change of it in one function.
        if program == optimised {
            let from = said.iter().find(|l| l.contains(" was computed from ") || l.contains(" is the low ")).unwrap_or_else(|| panic!("{mode}: {said:#?}"));
            assert_eq!(lines_of(from), [marker_line(marker)], "{mode}: {said:#?}");
        }
    }
}

/// Two numbers are returned in one register. The optimised build named unfollowed.rs:PACKED, where the second is put beside the first, before the line that made
/// the first.
#[test]
fn a_number_that_was_put_beside_another_was_not_computed_there() {
    for ((said, _), from) in named_by_build("packed", &["ONEHIGH"], &["ONEHIGH"]).into_iter().zip(["5, the value the assert expected, at ", "constants in the code at "]) {
        assert!(said.iter().any(|l| l.starts_with(&format!("retrace:   6 was computed from {from}"))), "{said:#?}");
    }
}

/// The byte is on a page of a system library that is not in memory before the load that read it, or before the send. `explain` ended with an error of its own at
/// the load, and then stopped there. Printed now, of the first:
///   left came from ... (read in unfollowed::page at unfollowed.rs:LOADED)
///   no earlier write to it: it holds what it held when the program started
#[test]
fn a_page_that_nothing_read_before_is_read_after_the_load() {
    for (said, origin) in named_by_build("page", &["LOADED"], &["LOADED"]) {
        assert_eq!(said.last().map(String::as_str), Some(NOT_WRITTEN), "{said:#?}");
        assert!(origin["stopped"].is_null(), "{origin}");
    }
    for program in [retrace_guest::UNFOLLOWED, retrace_guest::UNFOLLOWED_O] {
        let (said, _, origin) = explained_in(program, "sentpage");
        assert!(said.iter().any(|l| l.starts_with("retrace:   received from sendto (133) ")), "{said:#?}");
        assert_eq!(said.last().map(String::as_str), Some("retrace:   no earlier write to the sent bytes: they held what they held when the program started"), "{said:#?}");
        assert!(origin["stopped"].is_null(), "{origin}");
    }
}

/// Of a number that was sent in two halves only the first byte is followed, as `last-write` says it is. Printed now:
///   received from sendto (133) ...
///     the 8 bytes came from more than one send; following the first byte
///   copied by unfollowed::halves at unfollowed.rs:FIRSTHALF
///   9 may be the low byte of a longer value, a constant in the code of unfollowed::main
/// All eight bytes were looked for where the first half was sent from, and in the build without optimisation the last line was
/// `could not follow it further: the store does not cover the value`. A relay that sends it on whole changes nothing, and nor
/// does it that the assert compares what was received where it was received.
#[test]
fn a_number_that_was_sent_in_two_halves_is_followed_by_its_first_byte() {
    for program in [retrace_guest::UNFOLLOWED, retrace_guest::UNFOLLOWED_O] {
        for mode in ["twosends", "relayed", "inplace"] {
            let (said, named, origin) = explained_in(program, mode);
            assert!(named.contains(&marker_line("FIRSTHALF")) && !named.contains(&marker_line("REFILLED")), "{program}, {mode}: {said:#?}");
            assert!(said.iter().any(|l| l == "retrace:   9 may be the low byte of a longer value, a constant in the code of unfollowed::main"), "{program}, {mode}: {said:#?}");
            assert!(said.iter().any(|l| l == "retrace:     value after: 9" || l.starts_with("retrace:     value after: 9 (")), "{program}, {mode}: {said:#?}");
            assert!(origin["stopped"].is_null(), "{program}, {mode}: {origin}");
            // It is said once, of the read of what was sent in two.
            const FIRST: &str = "retrace:     the 8 bytes came from more than one send; following the first byte";
            let at: Vec<usize> = said.iter().enumerate().filter(|(_, l)| l.contains("following the first byte")).map(|(i, _)| i).collect();
            let [at] = at.as_slice() else { panic!("{program}, {mode}: {said:#?}") };
            assert!(said[*at] == FIRST && said[at - 1].starts_with("retrace:   received from "), "{program}, {mode}: {said:#?}");
            let via = origin["via"].as_array().unwrap();
            assert_eq!(via.iter().map(|v| v["last_write"]["first_byte_of"].as_u64()).collect::<Vec<_>>(), [vec![None; via.len() - 1], vec![Some(8)]].concat(), "{program}, {mode}: {origin}");
        }
    }
}

/// The sign of a number is a constant of the line that is named, and the digit after it came through a system call in a register. The stop is the digit's:
///   last write: unfollowed::digit at unfollowed.rs:SIGN
///   could not follow it further: the digit '5' after the sign was followed, and the value came from before the last system call
#[test]
fn a_stop_that_is_the_digits_says_so_after_the_line_of_the_sign() {
    const STOP: &str = "the digit '5' after the sign was followed, and the value came from before the last system call";
    for program in [retrace_guest::UNFOLLOWED, retrace_guest::UNFOLLOWED_O] {
        let (said, named, origin) = explained_in(program, "digit");
        assert_eq!(named.first(), Some(&marker_line("SIGN")), "{said:#?}");
        assert_eq!(said.last(), Some(&format!("retrace:   could not follow it further: {STOP}")), "{said:#?}");
        assert_eq!(origin["stopped"], STOP, "{origin}");
    }
}

/// One function makes a 0, the next adds one, and a third shifts it away, which leaves a 0 again: that is the upper half of the 1, as the third took it. It was said to be the
/// first's.
#[test]
fn a_zero_that_was_computed_from_a_zero_is_not_that_zero() {
    for (said, _) in named_by_build("cleared", &[], &[]) {
        assert!(!said.iter().any(|l| l.contains("_zero")), "{said:#?}");
    }
}

#[test]
#[ignore = "a 0 that a step computed without a number from memory is called a constant; no ordinary program shows it (guide)"]
fn a_zero_that_was_computed_from_a_zero_is_said_to_be_part_of_the_1() {
    for (said, _) in named_by_build("cleared", &[], &[]) {
        assert!(said.iter().any(|l| l == "retrace:   0 is bits 32 to 63 of 1 in _upper"), "{said:#?}");
    }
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
