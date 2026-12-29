//! M67: `explain` on a number that lies with others in one register or one word. How wide the number is comes from the code and never from what the bytes hold: a
//! neighbour that is 0 looks like the upper half of the number, and what was computed for the neighbour was then said of it. The programs are the modes of
//! `retrace-guest/rs/beside.rs`, in a build without optimisation and one with.
mod util;

/// The line of the fixture that has the comment `marker`.
fn marker_line(marker: &str) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/beside.rs")).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.ends_with(&format!("// {marker}"))).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{marker} is on lines {found:?}") };
    line as u64
}

/// What `explain` says of the failing assert: the text, and `origin` of its left operand.
fn explained(program: &str, args: &[&str]) -> (String, serde_json::Value) {
    let (text, operand) = said_of(program, args);
    assert!(operand["origin"].is_object(), "{operand}");
    (text, operand["origin"].clone())
}

/// The same where its left operand may not have been followed: the text, and all of the operand.
fn said_of(program: &str, args: &[&str]) -> (String, serde_json::Value) { said_noting(program, args, None) }

/// The same where the check of the sentences notes something of this answer: the row names the note, and no other one may be said.
fn said_noting(program: &str, args: &[&str], note: Option<&str>) -> (String, serde_json::Value) {
    let (run, trace) = util::record_dynamic_args(program, args);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let said = said_in(program, &trace, note);
    std::fs::remove_file(&trace).unwrap();
    said
}

/// What `explain` says of the recording `trace`, as `said_of` has it.
fn said_in(program: &str, trace: &std::path::Path, note: Option<&str>) -> (String, serde_json::Value) {
    // With the variable set by the test, `run_bounded` asks for no silence: the notes are held here.
    let env: &[(&str, &str)] = if note.is_some() { &[(util::SENTENCES, "1")] } else { &[] };
    let debug = |extra: &[&str]| {
        let mut args = vec!["debug", trace.to_str().unwrap()];
        args.extend_from_slice(extra);
        let r = util::run_bounded(util::bin(), &args, env, 300);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        if let Some(note) = note {
            let noted: Vec<&str> = r.stderr.lines().filter(|l| l.contains("a sentence that ")).collect();
            assert!(!noted.is_empty() && noted.iter().all(|l| l.contains(note)), "{note:?} is noted and nothing else:\n{}", r.stderr);
        }
        String::from_utf8_lossy(&r.stdout).into_owned()
    };
    let text = debug(&["--script", "explain"]);
    let json: serde_json::Value = serde_json::from_str(debug(&["--json", "--script", "explain"]).lines().next().unwrap()).unwrap();
    let text: Vec<String> = text.lines().map(String::from).collect();
    util::optimised_lines_are_near(program, &text, &json["panics"]);
    let mut operand = json["panics"][0]["operand"].clone();
    util::without_as_one_number(&mut operand);
    (util::read_as_at(text).join("\n"), operand)
}

/// What each number that was computed was computed from, from the one that is written as text back.
fn chain(origin: &serde_json::Value) -> Vec<(String, Vec<String>)> {
    let of = |v: &serde_json::Value| v["value"].as_str().unwrap().to_string();
    let steps = origin["steps"].as_array().map_or(&[][..], |s| s);
    steps.iter().filter(|s| s["kind"] == "computed").map(|s| (of(s), s["inputs"].as_array().unwrap().iter().map(of).collect())).collect()
}

/// What the number that is written as text was computed from, the number first.
fn computed(origin: &serde_json::Value) -> Option<(String, Vec<String>)> { chain(origin).into_iter().next() }

/// Whether `text` has a line that starts with `start` and names the fixture's line `marker`.
fn says(text: &str, start: &str, marker: &str) -> bool {
    let place = format!("beside.rs:{}", marker_line(marker));
    text.lines().any(|l| l.trim_start_matches("retrace:").trim_start().starts_with(start) && l.split(' ').any(|word| word.trim_end_matches(':').ends_with(&place)))
}

/// In the build `program`, the number that is written as text was computed at `marker` from `inputs`. Returns the text.
fn is_from(program: &str, args: &str, marker: &str, value: &str, inputs: &[&str]) -> String { is_from_noting(program, args, marker, value, inputs, None) }

fn is_from_noting(program: &str, args: &str, marker: &str, value: &str, inputs: &[&str], note: Option<&str>) -> String {
    let (text, operand) = said_noting(program, &args.split(' ').collect::<Vec<_>>(), note);
    let origin = operand["origin"].clone();
    assert_eq!(computed(&origin), Some((value.to_string(), inputs.iter().map(|i| i.to_string()).collect())), "{program} {args}\n{text}");
    assert!(says(&text, &format!("{value} was computed from "), marker), "{program} {args}: at {marker}\n{text}");
    text
}

const BUILDS: [&str; 2] = [retrace_guest::BESIDE, retrace_guest::BESIDE_O];

/// The one line of the fixture that has `code`, where no comment marks it.
fn line_with(code: &str) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/beside.rs")).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.contains(code)).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{code:?} is on lines {found:?}") };
    line as u64
}

/// The line of `key` that puts the two numbers into one word.
fn key_line(text: &str, start: &str) -> bool {
    let place = format!("beside.rs:{}", line_with("u64::from(m) << 32 | u64::from(n)"));
    text.lines().any(|l| l.trim_start_matches("retrace:").trim_start().starts_with(start) && l.split(' ').any(|word| word.trim_end_matches(':').ends_with(&place)))
}

/// With `3 2` the number lies below 5 in one `u64` of the program's. Without optimisation all of that word is said, and what it was computed from.
fn is_part_of_a_word(args: &str, marker: &str, value: u64, inputs: &[&str]) {
    let whole = ((5u64 << 32) + value).to_string();
    let text = is_from(retrace_guest::BESIDE, args, marker, &whole, inputs);
    assert!(text.lines().any(|l| l == format!("retrace:   {value} is the low 4 bytes of {whole}")), "{args}\n{text}");
}

/// Optimised, the answer ends where the number was taken out of the word that it came in, at the line of `function` that made the word.
fn stops_at_the_word(args: &str, value: &str, part: &str, function: &str, marker: &str) {
    let (text, origin) = explained(retrace_guest::BESIDE_O, &args.split(' ').collect::<Vec<_>>());
    // The answer names no inputs, so a list of them, right or wrong, would be red.
    assert_eq!(chain(&origin), [(value.to_string(), vec![])], "{args}\n{text}");
    assert!(!text.contains(" was computed from "), "{args}\n{text}");
    assert!(says(&text, &format!("{value} is {part} of a longer value, computed in beside::{function} "), marker), "{args}\n{text}");
    assert!(text.lines().any(|l| l == format!("retrace:   could not follow it further: {value} may have been a number of its own in a longer value")), "{args}\n{text}");
}

/// Four `u16` in one register, the first of them made of `v[0]` alone. The optimised build said `5 was computed from 3 values: 4, 0, 0` for `4 0 0`, at the
/// line that put the four together.
#[test]
fn the_first_of_four_numbers_is_not_made_of_the_others() {
    for program in BUILDS {
        for (numbers, value, input) in [("4 3 2", "5", "4"), ("4 0 0", "5", "4"), ("0 0 0", "1", "0")] {
            is_from(program, &format!("quad {numbers}"), "FIRST", value, &[input]);
            if program == retrace_guest::BESIDE && numbers != "0 0 0" {
                // The line is said and no inputs are listed. The ignored row below asks for them.
                let (text, origin) = explained(program, &["quadkept"].into_iter().chain(numbers.split(' ')).collect::<Vec<_>>());
                assert!(says(&text, "computed in beside::first ", "FIRST"), "{program} {numbers}\n{text}");
                assert!(chain(&origin).is_empty(), "{program} {numbers}\n{text}");
                continue;
            }
            kept_first_of_four(program, numbers, value, input);
        }
    }
}

/// With a system call between the store and the read, the chase goes through memory, and the store is one of all four.
fn kept_first_of_four(program: &str, numbers: &str, value: &str, input: &str) {
    let text = is_from(program, &format!("quadkept {numbers}"), "FIRST", value, &[input]);
    assert!(says(&text, "computed in beside::first ", "FIRST"), "{program} {numbers}\n{text}");
}

#[test]
#[ignore = "without optimisation the first of four numbers that were kept is followed to its function and no further"]
fn the_first_of_four_numbers_that_were_kept_is_followed_without_optimisation() {
    for numbers in ["4 3 2", "4 0 0"] { kept_first_of_four(retrace_guest::BESIDE, numbers, "5", "4"); }
}

/// The same four in a struct whose other numbers are what the first of them is, moved whole before and after a system call: no instruction has the number
/// alone but the formatter's. Without optimisation the answer ended at the table of digits.
#[test]
fn a_number_that_was_moved_with_its_struct_is_followed_to_where_it_was_made() {
    for program in BUILDS {
        // Without optimisation the check strikes a sentence of all of the struct before it is printed.
        for (numbers, value, input) in [("4 3 2", "5", "4"), ("4 0 0", "5", "4"), ("299 5 0", "300", "299")] {
            let note = (program == retrace_guest::BESIDE).then_some(util::NOT_BORNE_OUT);
            is_from_noting(program, &format!("quadmoved {numbers}"), "FIRST", value, &[input], note);
        }
    }
}

/// A block that is moved can have a zero or a sign in it that a load made, and a number that is read there with it is not one that was moved. The optimised
/// build named the line that wrote the text: `256 was computed from 1`, and `0 was computed from 5` for the sign of 5.
#[test]
fn a_number_is_not_said_to_be_moved_where_a_load_made_a_part_of_it() {
    for program in BUILDS {
        let (text, origin) = explained(program, &["framed", "0", "77"]);
        assert_eq!(computed(&origin), None, "{program}\n{text}");
        assert!(!text.contains(" was computed from "), "{program}\n{text}");
    }
    let (text, _) = explained(retrace_guest::BESIDE, &["widened", "4"]);
    assert!(says(&text, "0 is bits 32 to 63 of 5 ", "UPPER"), "{text}");
    let (text, origin) = explained(retrace_guest::BESIDE_O, &["widened", "4"]);
    assert_eq!(computed(&origin), None, "{text}");
}

/// Two `u32` in one register, the second of them. Its inputs are those of the second, whatever the first is.
#[test]
fn the_second_of_two_numbers_is_not_made_of_the_first() {
    for program in BUILDS {
        for mode in ["pair", "pairkept"] {
            for (numbers, value, inputs) in [("4294967295 0 0", "0", ["0", "0"]), ("4294967295 6 7", "13", ["6", "7"]), ("4 0 0", "0", ["0", "0"])] {
                if program == retrace_guest::BESIDE_O && mode == "pair" && value == "0" {
                    // The answer ends where the number was taken out of its register, and names no inputs.
                    let (text, origin) = explained(program, &[&[mode], numbers.split(' ').collect::<Vec<_>>().as_slice()].concat());
                    let place = format!("beside.rs:{}", line_with("fn pair_text"));
                    assert_eq!(computed(&origin), None, "{numbers}\n{text}");
                    assert!(text.lines().any(|l| l.starts_with("retrace:   could not follow it further: 0 was cut from a longer value ") && l.ends_with(&place)), "{numbers}\n{text}");
                    continue;
                }
                second_of_two(program, mode, numbers, value, inputs);
            }
        }
    }
}

fn second_of_two(program: &str, mode: &str, numbers: &str, value: &str, inputs: [&str; 2]) {
    let (text, origin) = explained(program, &[&[mode], numbers.split(' ').collect::<Vec<_>>().as_slice()].concat());
    let (of, from) = computed(&origin).unwrap_or_else(|| panic!("{program} {mode} {numbers}: nothing was computed\n{text}"));
    assert_eq!((of.as_str(), from), (value, inputs.map(String::from).to_vec()), "{program} {mode} {numbers}\n{text}");
}

#[test]
#[ignore = "optimised, of two numbers in one register a second one that is 0 is followed to where it was taken out and no further"]
fn the_second_of_two_numbers_that_is_0_is_followed_in_optimised_code() {
    for numbers in ["4294967295 0 0", "4 0 0"] { second_of_two(retrace_guest::BESIDE_O, "pair", numbers, "0", ["0", "0"]); }
}

/// The same where the optimised build has the formatter shift the second number down from the register that holds both. Of a part that doesn't start at the
/// lowest bit nothing is said. Before, `0 was computed from 3 values: -1, 0, 0`, of which the first is the other number's.
#[test]
fn of_the_upper_part_of_a_register_nothing_is_said() {
    is_from(retrace_guest::BESIDE, "pairread 4294967295 0 0", "SECOND", "0", &["0", "0"]);
    let (text, origin) = explained(retrace_guest::BESIDE_O, &["pairread", "4294967295", "0", "0"]);
    assert_eq!(computed(&origin), None, "{text}");
}

/// Two `u32` that were stored one by one and copied as one word, whose last write is the second's. The optimised build named the line of that one's store, and
/// nothing the first was made of.
#[test]
fn the_last_write_of_a_number_is_not_that_of_the_one_above_it() {
    for program in BUILDS {
        for numbers in ["4 0", "4 3"] {
            let text = is_from(program, &format!("copied {numbers}"), "FIRST", "5", &["4"]);
            assert!(says(&text, "last write: beside::fill ", "FILLED"), "{program} {numbers}\n{text}");
            // The copy wrote both numbers, and the store before it this one and no more.
            let last = text.split("retrace:   last write: beside::fill ").nth(1).unwrap().split("retrace:   last write: ").next().unwrap();
            assert!(!last.contains("so the line may be the neighbour's"), "{program} {numbers}\n{text}");
        }
    }
}

/// A number made of the two halves of a word is made where they come together, and not where the word was. One that is a word is made where that was.
#[test]
fn two_halves_of_a_word_are_two_numbers() {
    for program in BUILDS {
        // Without optimisation `apart` reads all of the word and calculates in 4 bytes: the word is what is said of it.
        let apart: &[&str] = if program == retrace_guest::BESIDE { &["17179869195", "1", "4"] } else { &["11", "1", "4"] };
        for (mode, marker, inputs) in [("aligned", "ALIGNED", &["17179869195", "1"][..]), ("scaled", "SCALED", &["55834574859", "1"]), ("apart", "APART", apart), ("plus", "PLUS", &["17179869195", "1"])] {
            let (text, origin) = explained(program, &[mode]);
            assert_eq!(computed(&origin), Some(("12".to_string(), inputs.iter().map(|i| i.to_string()).collect())), "{program} {mode}\n{text}");
            assert!(says(&text, "12 was computed in 4 bytes from ", marker), "{program} {mode}: at {marker}\n{text}");
        }
        is_from(program, "rounded", "NEXT", "12", &["11", "1"]);
    }
}

/// What is done with one of the numbers in a register is done with that one, and has nothing of the others. With those 0 the optimised build said
/// `6 was computed from 3 values: 4, 0, 0`. The line is the last one that changed the number.
#[test]
fn what_is_made_of_one_number_has_nothing_of_those_beside_it() {
    for program in BUILDS {
        for beside in ["0 0", "3 2"] {
            // Optimised, with numbers beside the 4, the step that is named left all of the register, which the check of the sentences notes: the sentence is right.
            for (mode, by, marker, value, inputs, note) in [
                ("inc", "", "INC", "6", &["4"][..], "6 was computed, of the 327686"), ("thrice", "", "THRICE", "15", &["4"], "15 was computed, of the 983055"),
                ("by", " 2", "BY", "7", &["4", "2"], "7 was computed, of the 327687"), ("passed", "", "PASSED", "6", &["4"], "6 was computed, of the 327686"),
                ("octet", "", "OCTET", "6", &["4"], "6 was computed, of the 1286"),
            ] {
                let noted = (program == retrace_guest::BESIDE_O && beside == "3 2").then(|| format!("its step left more than: {note} at pc "));
                is_from_noting(program, &format!("{mode} 4 {beside}{by}"), marker, value, inputs, noted.as_deref());
            }
        }
        is_from(program, "key 4 0 0", "BUMPED", "6", &["4"]);
        is_from(program, "keyby 4 0 0 2", "RAISED", "7", &["4", "2"]);
    }
    is_part_of_a_word("key 4 3 2", "BUMPED", 6, &["4", "3", "2"]);
    is_part_of_a_word("keyby 4 3 2 2", "RAISED", 7, &["4", "3", "2", "2"]);
    stops_at_the_word("key 4 3 2", "6", "the low 4 bytes", "bumped", "BUMPED");
    is_from_noting(retrace_guest::BESIDE_O, "keyby 4 3 2 2", "RAISED", "7", &["4", "2"], Some("its step left more than: 7 was computed, of the 21474836487 at pc "));
}

/// However many digits it has: the formatter asks for them, or divides by 10000, in other steps for each. Of four there was no answer without optimisation.
#[test]
fn a_number_below_another_is_followed_with_one_to_five_digits() {
    for (from, value) in [("4", 6u64), ("43", 45), ("299", 301), ("6103", 6105), ("70000", 70002)] {
        for program in BUILDS { is_from(program, &format!("key {from} 0 0"), "BUMPED", &value.to_string(), &[from]); }
        is_part_of_a_word(&format!("key {from} 3 2"), "BUMPED", value, &[from, "3", "2"]);
        stops_at_the_word(&format!("key {from} 3 2"), &value.to_string(), "the low 4 bytes", "bumped", "BUMPED");
    }
}

/// The same where a system call came between: the number is read back from memory, and what it was made of there has nothing of the others either.
#[test]
fn a_number_that_was_read_back_is_made_of_nothing_beside_it() {
    let from = |of: &str, one: &[&str]| (of.to_string(), one.iter().map(|o| o.to_string()).collect::<Vec<_>>());
    let as_one = |program: &str, mode: &str, marker: &str, beside: &str| {
        let (text, origin) = explained(program, &[&[mode, "4"], beside.split(' ').collect::<Vec<_>>().as_slice()].concat());
        assert_eq!(chain(&origin), [from("6", &["5"]), from("5", &["4"])], "{program} {mode} {beside}\n{text}");
        assert!(says(&text, "6 was computed from 5", marker) && says(&text, "5 was computed from 4 ", "FIRST"), "{program} {mode} {beside}\n{text}");
    };
    for (mode, marker) in [("inckept", "INC"), ("octetkept", "OCTET")] {
        for program in BUILDS { as_one(program, mode, marker, "0 0"); }
        as_one(retrace_guest::BESIDE, mode, marker, "3 2");
    }
    as_one(retrace_guest::BESIDE_O, "keykept", "BUMPED", "0 0");
    // Without optimisation the key is followed as the `u64` that it is, to the line that put it together: the line of `first` is not said.
    let (text, origin) = explained(retrace_guest::BESIDE, &["keykept", "4", "0", "0"]);
    assert_eq!(chain(&origin), [from("6", &["5"]), from("5", &["4", "0", "0"])], "{text}");
    assert!(says(&text, "6 was computed from 5", "BUMPED") && key_line(&text, "5 was computed from 3 values "), "{text}");
    let (text, origin) = explained(retrace_guest::BESIDE, &["keykept", "4", "3", "2"]);
    assert_eq!(chain(&origin), [from("21474836486", &["21474836485"]), from("21474836485", &["4", "3", "2"])], "{text}");
    assert!(text.lines().any(|l| l == "retrace:   6 is the low 4 bytes of 21474836486"), "{text}");
    assert!(says(&text, "21474836486 was computed from 21474836485 ", "BUMPED") && key_line(&text, "21474836485 was computed from 3 values "), "{text}");
    stops_at_the_word("inckept 4 3 2", "6", "the low 2 bytes", "inc", "INC");
    stops_at_the_word("octetkept 4 3 2", "6", "the low byte", "octet", "OCTET");
    stops_at_the_word("keykept 4 3 2", "6", "the low 4 bytes", "bumped", "BUMPED");
}

/// A step that changes the lowest bits of a number leaves it one, however few digits it has. There was no answer for one digit.
#[test]
fn a_number_whose_lowest_bits_a_step_changed_is_followed() {
    for program in BUILDS {
        for (mode, marker, value) in [("even 4 3", "EVEN", "6"), ("odd 4 2", "ODD", "7"), ("flipped 4 3", "FLIPPED", "6"), ("fours 5 1", "FOURS", "4")] {
            let (text, origin) = explained(program, &mode.split(' ').collect::<Vec<_>>());
            assert_eq!(computed(&origin).map(|(of, _)| of).as_deref(), Some(value), "{program} {mode}\n{text}");
            assert!(says(&text, &format!("{value} was computed from "), marker), "{program} {mode}\n{text}");
        }
    }
}

/// Every part of a number that was put together is one of what it was made of, the zeros too: the formatter says how wide the number is. For 1000 there was no
/// answer, and of the four bytes of 300 two were named.
#[test]
fn a_number_is_made_of_all_of_the_parts_that_were_put_together() {
    for program in BUILDS {
        for low in ["5", "44", "300", "1000", "5000", "9998", "70000"] { is_from(program, &format!("joined 0 {low}"), "JOINED", low, &["0", low]); }
    }
    for (bytes, value) in [("0 0 0 5", "5"), ("0 0 0 44", "44"), ("0 0 1 44", "300"), ("0 1 17 112", "70000")] {
        let (text, _) = explained(retrace_guest::BESIDE, &[&["turned"], bytes.split(' ').collect::<Vec<_>>().as_slice()].concat());
        assert!(says(&text, &format!("{value} was computed from "), "TURNED"), "{bytes}\n{text}");
        // One line for each of them, or for several that `explain` puts together.
        let of = text.lines().skip_while(|l| !l.contains(" was computed from ")).skip(1).take_while(|l| !l.contains("  in "));
        let places: usize = of.map(|l| l.split("put together of ").nth(1).map_or(1, |n| n.split(' ').next().unwrap().parse().unwrap())).sum();
        assert_eq!(places, 4, "{bytes}\n{text}");
    }
}

/// Four numbers that were compared all at once with four others are still four.
#[test]
fn a_comparison_of_all_that_a_register_holds_does_not_make_it_one_number() {
    for program in BUILDS { is_from(program, "equal 4 0 0", "FIRST", "5", &["4"]); }
}

/// The last store to a number of eight bytes wrote its upper half, and the one before that the lower: both are named, whatever the upper half holds, and the chase
/// ends there. It went on from the lower half alone where the upper was 0, and named neither where it was not.
#[test]
fn a_number_that_was_written_in_parts_names_the_store_of_each() {
    for program in BUILDS {
        for (numbers, value) in [("4 0 0", "5"), ("43 0 0", "44"), ("69999 0 0", "70000"), ("4 1 0", "4294967301")] {
            for mode in ["halves", "halvestyped", "halvescopied"] {
                let (text, origin) = explained(program, &[&[mode], numbers.split(' ').collect::<Vec<_>>().as_slice()].concat());
                assert_eq!((&origin["stopped"], chain(&origin)), (&serde_json::json!("it was written in parts"), vec![]), "{program} {mode} {value}\n{text}");
                let store = |lw: &serde_json::Value| (lw["line"].as_u64(), lw["part"].clone());
                let last = &origin["last_write"];
                assert_eq!(store(last), (Some(marker_line("SET_HIGH")), serde_json::json!({ "bytes": [4, 5, 6, 7], "of": 8 })), "{program} {mode} {value}: {last}");
                assert_eq!(store(&last["rest"]), (Some(marker_line("SET_LOW")), serde_json::json!({ "bytes": [0, 1, 2, 3], "of": 8 })), "{program} {mode} {value}: {last}");
                let lines: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("retrace:")).map(str::trim).collect();
                let at = lines.iter().position(|l| l.starts_with("last write: beside::set_high ")).unwrap_or_else(|| panic!("{program} {mode} {value}\n{text}"));
                assert!(lines[at].ends_with(", to the high 4 of the 8 bytes of the number"), "{program} {mode} {value}\n{text}");
                assert!(lines[at + 1].starts_with("the low 4 bytes were last written by beside::set_low at "), "{program} {mode} {value}\n{text}");
                assert!(lines.contains(&"could not follow it further: it was written in parts"), "{program} {mode} {value}\n{text}");
            }
        }
    }
}

/// The same number in an assert of whose operand the debug info has no type, as in the build without optimisation: only the value says how wide it is. The bytes
/// that hold it are followed, and that a later store wrote the others is said. It wasn't.
#[test]
fn of_a_number_without_a_type_a_later_store_beside_it_is_said() {
    for (numbers, value) in [("4 0 0", "5"), ("43 0 0", "44"), ("69999 0 0", "70000")] {
        let (text, _) = explained(retrace_guest::BESIDE, &[&["halvesuntyped"], numbers.split(' ').collect::<Vec<_>>().as_slice()].concat());
        assert!(text.contains("its type is not in the debug info"), "{value}\n{text}");
        assert!(says(&text, "last write: beside::set_low ", "SET_LOW"), "{value}\n{text}");
        assert!(text.lines().any(|l| l.contains("last write: beside::set_low ") && l.ends_with(", to the low 4 of the 8 bytes it was read with")), "{value}\n{text}");
        assert!(says(&text, "computed in beside::first ", "FIRST"), "{value}\n{text}");
    }
}

/// A question about a number that a compiler asks together with one about the number above it says nothing of how wide either is. In the optimised build the 5 of
/// `4 0 0` was computed from 3 values, 4, 0 and 0, at the line that made the upper one.
#[test]
fn a_question_about_two_numbers_does_not_make_them_one() {
    for program in BUILDS {
        for mode in ["askboth", "askoctet", "askkey"] {
            let text = is_from(program, &format!("{mode} 4 0 0"), "FIRST", "5", &["4"]);
            assert!(!text.contains("beside::second"), "{program} {mode}\n{text}");
        }
    }
}

/// The same of a pair that was kept in memory over a system call, and that one load took into the register: nothing but the question says how wide the number is, and
/// it says nothing. Where the upper number was stored once more, that store is not one to the number.
#[test]
fn a_question_about_two_numbers_that_were_read_together_does_not_make_them_one() {
    for program in BUILDS {
        for mode in ["keptboth", "keptset"] {
            let text = is_from(program, &format!("{mode} 4 0 0"), "FIRST", "5", &["4"]);
            assert!(!text.contains("beside::second") && !text.contains("beside::set_upper"), "{program} {mode}\n{text}");
            let store = text.lines().find(|l| l.contains("last write: beside::main at ")).unwrap_or_else(|| panic!("{program} {mode}\n{text}"));
            assert_eq!(store.ends_with(", to the low 4 of the 8 bytes it was read with"), mode == "keptset" && program == retrace_guest::BESIDE_O, "{program} {mode}\n{text}");
        }
    }
}

const NOT_FOLLOWED: [&str; 2] = ["not stored elsewhere", "left is a value that the assert line itself stored"];

/// Bytes that were stored one by one and read as a number, whose type the assert does not say: 300 takes two of them, however many the number has. Neither store
/// was named, and the number was said to be computed on the assert line and not stored elsewhere.
#[test]
fn a_number_without_a_type_that_was_stored_byte_by_byte_names_the_stores() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["pushed", "300"]);
        assert!(text.contains("its type is not in the debug info") && NOT_FOLLOWED.iter().all(|said| !text.contains(said)), "{program}\n{text}");
        assert!(text.contains(", to the high byte of the 2 bytes of the number") && text.contains("the low byte was last written by "), "{program}\n{text}");
        assert!(text.contains("beside::push_each at ") && text.contains(&format!("beside.rs:{}", marker_line("PUSH_HIGH"))), "{program}\n{text}");
        let (text, _) = said_of(program, &["length", "300"]);
        assert!(NOT_FOLLOWED.iter().all(|said| !text.contains(said)), "{program}\n{text}");
        assert!(says(&text, "last write: beside::put_length ", "LENGTH_LOW") && says(&text, "the high byte was last written by beside::put_length ", "LENGTH_HIGH"), "{program}\n{text}");
        // They lie in memory with the highest first, so the last one that was stored is the low byte, and before it the number was 256.
        assert!(text.contains(", to the low byte of the 2 bytes of the number") && text.contains("value after: 300 (before: 256)"), "{program}\n{text}");
    }
}

/// Whether `text` names the fixture's line `marker` anywhere.
fn names(text: &str, marker: &str) -> bool { text.contains(&format!("beside.rs:{}", marker_line(marker))) }

/// A number that a mask took out of a word can have three bytes. The line that stored the 0 above them, the last of the four, wrote nothing of it: it was named as
/// its last write, `to the high byte of the 4 bytes of the number`.
#[test]
fn a_number_of_three_bytes_was_not_written_by_the_line_that_stored_the_byte_above_it() {
    for program in BUILDS {
        for (mode, own, other) in [("packet", "PUT_LEN", "PUT_SEQ"), ("pixel", "COLOUR", "ALPHA")] {
            for above in ["0", "5"] {
                let (text, _) = said_of(program, &[mode, "70001", above]);
                assert!(text.contains("70001") && !names(&text, other), "{program} {mode} {above}\n{text}");
                assert!(above == "0" || names(&text, own), "{program} {mode} {above}\n{text}");
            }
        }
    }
}

/// Four bytes that one line stored were sent through a socket, read with one call and masked, and the number needs three of them. How much a call wrote is asked of a
/// watch, which holds no three bytes: a search that asks it for the fewest that hold the number can't tell that the read brought all of it, and the answer ends there.
#[test]
fn a_number_of_three_bytes_that_came_through_a_socket_is_followed_to_its_sender() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["masked", "70001"]);
        assert!(text.contains("received from ") && says(&text, "copied by beside::set_colour ", "COLOUR"), "{program}\n{text}");
        assert!(text.contains("parsed from the text \"70001\"") && !text.contains("could not follow it further"), "{program}\n{text}");
    }
}

/// A number that lies across a multiple of 8 is more than one watchpoint can hold, so its last write is looked for in two pieces. Of one whose halves two lines
/// wrote, the upper first, the store that was named had the place of one and the bytes of the other: `put_lower, to the high 2 of the 4 bytes of the number`, and
/// the low two were the line's that had filled the buffer before.
#[test]
fn of_a_number_across_two_words_each_half_is_named_with_the_line_that_wrote_it() {
    for program in BUILDS {
        for at in ["5", "6", "7"] {
            let (text, _) = said_of(program, &["astride", at, "305419896"]);
            assert!(names(&text, "PUT_LOWER") && !names(&text, "BLANK"), "{program} at {at}\n{text}");
            // Without optimisation each byte is stored by itself, the second one last. It was said to be the high byte, which the other line wrote.
            assert!(program == retrace_guest::BESIDE_O || text.contains(", to byte 1 of the 4 bytes of the number"), "{program} at {at}\n{text}");
            // At 5 and 7 one of the halves lies across the two words too.
            if at != "6" || program != retrace_guest::BESIDE_O { continue; }
            let lines: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("retrace:")).map(str::trim).collect();
            let last = lines.iter().position(|l| l.starts_with("last write: beside::put_lower ")).unwrap_or_else(|| panic!("{program} at {at}\n{text}"));
            assert!(lines[last].ends_with(", to the low 2 of the 4 bytes of the number"), "{program} at {at}\n{text}");
            assert!(lines[last + 1].starts_with("the high 2 bytes were last written by beside::put_upper at "), "{program} at {at}\n{text}");
        }
    }
}

/// The three bytes of a packet's length, where the packet starts six bytes into its buffer. One line writes them, in the optimised build with two stores, the third
/// byte first. The later one was named with that third byte, and for the other two the function of `malloc` that had used the memory before.
#[test]
fn of_a_number_of_three_bytes_across_two_words_only_its_own_line_is_named() {
    for program in BUILDS {
        for above in ["0", "5"] {
            let (text, _) = said_of(program, &["packetat", "6", "70001", above]);
            assert!(names(&text, "PUT_THREE") && !names(&text, "PUT_SEQ"), "{program} {above}\n{text}");
            let by = if program == retrace_guest::BESIDE_O { " last written by beside::put_three at " } else { " last written by _platform_memmove " };
            assert!(text.lines().filter(|l| l.contains(" last written by ")).all(|l| l.contains(by)), "{program} {above}\n{text}");
        }
    }
}

/// A number that lies at an odd place in the buffer it was received in is looked for with what lies before it, as many bytes as a watchpoint holds. Where it was sent
/// from was taken to be where that was. Mostly the bytes there are not the number's, and there was no answer. Where they are the same, the line that stored the tag
/// before it was named.
#[test]
fn a_number_received_at_an_odd_place_was_sent_from_its_own_place() {
    for program in BUILDS {
        for (number, tag) in [("305419896", "2"), ("16843009", "1")] {
            let (text, _) = said_of(program, &["tagged", number, tag]);
            assert!(text.contains("received from ") && names(&text, "PUT_NUMBER") && !names(&text, "PUT_TAG"), "{program} {number} {tag}\n{text}");
        }
    }
}

/// The length of a packet was sent with the packet's number above it, which another line had stored after it. That line wrote nothing of the length. It was named for
/// it where the number is 0, with the length as `value after`, and with a 5 there was no answer. The same of a pipe, and of a relay between two sockets.
#[test]
fn a_number_of_three_bytes_that_was_sent_was_not_written_by_the_line_that_stored_the_byte_above_it() {
    for program in BUILDS {
        for (mode, above, sends) in [("packetsent", "0", 1), ("packetsent", "5", 1), ("packetpiped", "0", 1), ("packetrelayed", "0", 2)] {
            let (text, _) = said_of(program, &[mode, "70001", above]);
            assert!(!names(&text, "PUT_SEQ"), "{program} {mode} {above}\n{text}");
            assert_eq!(text.matches("received from ").count(), sends, "{program} {mode} {above}\n{text}");
            assert!(names(&text, "PUT_THREE"), "{program} {mode} {above}\n{text}");
        }
    }
}

/// The same where another program sent it, whose own recording says who wrote it.
#[test]
fn a_number_of_three_bytes_that_another_program_sent_was_not_written_by_the_line_that_stored_the_byte_above_it() {
    for (i, program) in BUILDS.into_iter().enumerate() {
        for above in ["0", "5"] {
            let dir = std::env::temp_dir().join(format!("retrace-beside-{}-{i}-{above}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let trace = dir.join("root.retrace");
            let run = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), program, "packetfrom", "70001", above], &[], 300);
            assert_eq!(run.code, Some(101), "the assert fails: {}", run.stderr);
            let (text, _) = said_in(program, &trace, None);
            assert!(text.contains("in that recording: sent by ") && !names(&text, "PUT_SEQ"), "{program} {above}\n{text}");
            assert!(names(&text, "PUT_THREE"), "{program} {above}\n{text}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// A header's word has a field in some of its bits, and one line stored the word, which without optimisation a copy of the library's does in pieces. After a send the
/// last piece that has some of the field was no longer named: `could not follow it further: the store does not cover the value` was all that was said.
#[test]
fn some_bits_of_a_word_that_was_sent_name_the_line_that_stored_the_word() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["fieldsent", "3021"]);
        assert!(text.contains("3021 is bits 4 to 15 of a longer value") && text.contains("received from "), "{program}\n{text}");
        assert!(names(&text, "PUT_FIELD") && !names(&text, "BLANK"), "{program}\n{text}");
    }
}

/// The same where another program sent it.
#[test]
fn some_bits_of_a_word_that_another_program_sent_name_the_line_that_stored_the_word() {
    for (i, program) in BUILDS.into_iter().enumerate() {
        let dir = std::env::temp_dir().join(format!("retrace-field-{}-{i}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let trace = dir.join("root.retrace");
        let run = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), program, "fieldfrom", "3021"], &[], 300);
        assert_eq!(run.code, Some(101), "the assert fails: {}", run.stderr);
        let (text, _) = said_in(program, &trace, None);
        assert!(text.contains("3021 is bits 4 to 15 of a longer value") && text.contains("in that recording: sent by "), "{program}\n{text}");
        assert!(names(&text, "PUT_FIELD") && !names(&text, "BLANK"), "{program}\n{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Four bytes that a file was read into were sent from an odd place, where no watchpoint holds them, and the operand lies in the receive buffer. Only the first of them was
/// asked about, and nothing said so, as the read of the file is the last write either way.
#[test]
fn where_only_the_first_byte_of_what_was_sent_is_followed_that_is_said() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["filed", "3021"]);
        assert!(text.contains("received from ") && text.contains("following the first byte of the 4") && text.contains("last write: syscall read "), "{program}\n{text}");
    }
}

/// Two writes made that field, each a byte of it, and the header was sent. The last of them was named, and nothing said that it wrote only some of the field. That the
/// store does not cover the value is not said of the line that copied all of the word.
#[test]
fn a_write_of_only_some_bits_of_what_was_sent_is_said_to_be_one() {
    const WHY: &str = "could not follow it further: the store does not cover the value";
    for program in BUILDS {
        let (text, _) = said_of(program, &["fieldbytes", "3021"]);
        assert!(says(&text, "last write: ", "FIELD_HIGH") && text.contains(WHY), "{program}\n{text}");
        let (text, _) = said_of(program, &["fieldread", "3021"]);
        assert!(text.contains("last write: syscall read ") && text.contains(WHY), "{program}\n{text}");
        let (text, _) = said_of(program, &["fieldcopied", "3021"]);
        assert!(says(&text, "last write: ", "COPY_WORD") && !text.contains(WHY), "{program}\n{text}");
    }
}

/// A number whose halves two lines wrote, and that was sent as one. The line that wrote the upper half was named as if it had written the number.
#[test]
fn a_number_that_was_sent_after_two_lines_wrote_it_names_both() {
    for program in BUILDS {
        for (numbers, value) in [(["4", "0", "0"], "5"), (["4", "1", "0"], "4294967301")] {
            let (text, origin) = explained(program, &[&["halvessent"], &numbers[..]].concat());
            assert!(text.contains("received from ") && origin["stopped"] == "it was written in parts", "{program} {value}\n{text}");
            let store = |lw: &serde_json::Value| (lw["line"].as_u64(), lw["part"]["bytes"].clone());
            let last = &origin["last_write"];
            assert_eq!(store(last), (Some(marker_line("SET_HIGH")), serde_json::json!([4, 5, 6, 7])), "{program} {value}\n{text}");
            assert_eq!(store(&last["rest"]), (Some(marker_line("SET_LOW")), serde_json::json!([0, 1, 2, 3])), "{program} {value}\n{text}");
        }
    }
}


/// One `writev` can take the bytes of a number from three places. The first and the last lay as far apart as in the number, and the one between them came from somewhere else: the line that
/// had stored the same byte beside them was named for it, which nobody sent.
#[test]
#[ignore = "a number whose middle byte one writev sent from another place is followed as one"]
fn a_number_whose_middle_byte_was_sent_from_another_place_is_not_followed_as_one() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["gathered", "70001"]);
        assert!(text.contains("following the first byte"), "{program}\n{text}");
    }
}

/// One read can bring the bytes of two sends, and where they lie across a multiple of 8 no one watch holds them. The upper byte came by the second send, from a place that another line
/// stored: `70001` was said to be of the line that had stored it beside the first two, which nobody sent.
#[test]
fn a_number_whose_bytes_came_by_two_sends_is_not_said_to_be_of_the_first() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["twosends", "70001"]);
        assert!(text.contains("bytes came from more than one send; following the first byte"), "{program}\n{text}");
    }
}

/// Where the line that stored the number wrote the byte above it too, and another line that byte once more, the first of them is the one that the number is from.
/// Both answers ended with `the store does not cover the value`.
#[test]
fn a_number_of_three_bytes_is_followed_from_the_store_that_wrote_more_than_it() {
    for mode in ["pixel", "shifted"] {
        let (text, _) = said_of(retrace_guest::BESIDE_O, &[mode, "70001", "0"]);
        assert!(says(&text, "copied by beside::set_colour ", "COLOUR") && text.contains("parsed from the text \"70001\"") && !names(&text, "ALPHA"), "{mode}\n{text}");
    }
}

/// Without line information nothing tells the assert line from another of its function. Every store of the function was said to be one that the assert line itself
/// made. The store is named by its function, and where the value was computed in another, that is still said.
#[test]
fn without_line_information_no_store_is_said_to_be_the_assert_lines_own() {
    for program in [retrace_guest::BESIDE_N, retrace_guest::BESIDE_NO] {
        let (text, operand) = said_of(program, &["early", "0"]);
        assert!(!text.contains("the assert line itself stored") && text.contains("last write: beside::early on thread 0"), "{program}\n{text}");
        assert_eq!((&operand["temporary"], &operand["last_write"]["function"]), (&serde_json::json!(false), &serde_json::json!("beside::early")), "{program}\n{text}");
        let (text, operand) = said_of(program, &["made", "700", "3"]);
        assert!(text.contains("left was computed in beside::product: ") && operand["temporary"] == false, "{program}\n{text}");
    }
    for program in BUILDS {
        let (text, _) = said_of(program, &["early", "0"]);
        assert!(says(&text, "last write: beside::early ", "EARLY"), "{program}\n{text}");
    }
}

/// Where the chase stops before it knows what the assert line stored, that is all that is said: whether the value was computed there, or is in memory elsewhere too,
/// is not known. Here it is what a system call returned.
#[test]
fn a_value_that_could_not_be_followed_is_not_said_to_be_computed_on_the_assert_line() {
    let place = format!("beside.rs:{}): ask: retrace debug ", marker_line("PARENT"));
    for program in BUILDS {
        let (text, _) = said_of(program, &["parent", "0"]);
        assert!(text.lines().any(|l| l.contains("left is a value that the assert line itself stored (") && l.contains(&place)) && !text.contains("computed"), "{program}\n{text}");
        assert!(text.contains("could not follow it further: the value came from before the last system call"), "{program}\n{text}");
    }
}

/// 457 was stored, its upper byte was cleared, and the struct that it is in was moved. The 201 that was written as text is no number of the line that made the
/// 457, and the line that cleared the byte is named.
#[test]
fn a_number_that_was_cut_in_a_struct_and_moved_is_not_the_one_that_was_stored() {
    for program in BUILDS {
        // Without optimisation the check strikes a sentence of all of the struct before it is printed.
        let note = (program == retrace_guest::BESIDE).then_some("its step does not bear out: 201 is the low 2 bytes of 1958505087177 at ");
        let (text, operand) = said_noting(program, &["quadcut", "456", "0", "0"], note);
        let origin = &operand["origin"];
        assert_eq!((computed(origin), &origin["stopped"]), (None, &serde_json::json!("it was written in parts")), "{program}\n{text}");
        let last = &origin["last_write"];
        assert_eq!((last["line"].as_u64(), &last["part"]), (Some(marker_line("CUT")), &serde_json::json!({ "bytes": [1], "of": 2 })), "{program}: {last}");
        assert_eq!(last["rest"]["part"], serde_json::json!({ "bytes": [0], "of": 2 }), "{program}: {last}");
        assert!(!text.contains(" was computed from "), "{program}\n{text}");
    }
}

/// The function that is said to have computed the number itself, the first `computed in` before anything is said of what it was computed from, or the place
/// where a `computed at` names no function.
fn maker(text: &str) -> Option<&str> {
    let by = text.split(" was computed from ").next()?.lines().find_map(|l| ["computed in ", "computed at "].iter().find_map(|form| Some(l.split_once(form)?.1)))?;
    by.split(" at ").next()?.split(": ask").next()
}

#[test]
fn who_made_a_number_is_read_from_each_form_of_the_line() {
    for (line, by) in [
        ("retrace:     computed in a::b at /w/a.rs:3", Some("a::b")), ("retrace:     computed in a::b", Some("a::b")), ("retrace:     computed at /w/a.rs:3", Some("/w/a.rs:3")),
        ("retrace:   left was computed in a::b at /w/a.rs:3: ask: retrace debug t", Some("a::b")), ("retrace:   5 was computed from 4 at /w/a.rs:3\nretrace:     computed in a::b", None),
    ] { assert_eq!(maker(line), by, "{line}"); }
}

/// The function that made a number is not said to have made a part of it. In the optimised build one instruction cuts the product and puts it beside another, and
/// the function it is in is named, whichever instruction it is. A store of fewer bytes than a register has, as in the other build, is as silent as a load of
/// fewer, and there none is named. It was the product's for all of them but `cuthigh` in the optimised build.
#[test]
fn a_part_of_a_number_was_not_computed_where_the_number_was() {
    for (mode, cut) in [("cutlow", "_beside_low"), ("cuthigh", "_beside_high"), ("cutthree", "_beside_three")] {
        for beside in ["0", "8"] {
            let (text, _) = explained(retrace_guest::BESIDE_O, &[mode, beside]);
            assert_eq!(maker(&text), Some(cut), "{mode} {beside}\n{text}");
            let (text, _) = explained(retrace_guest::BESIDE, &[mode, beside]);
            assert_eq!(maker(&text), None, "{mode} {beside}\n{text}");
        }
    }
    // 4294967289 is no difference of 3 and 10: the program had 18446744073709551609 for that.
    for program in [retrace_guest::BESIDE, retrace_guest::BESIDE_O] {
        let (text, _) = explained(program, &["below"]);
        assert!(text.contains("4294967289 is the low 4 bytes of 18446744073709551609") && !text.contains("4294967289 was computed"), "{program}: {text}");
        assert!(text.lines().any(|l| l.starts_with("retrace:   18446744073709551609") && l.contains(" was computed from ")), "{program}: {text}");
    }
}

/// What was above a number can be replaced, whatever it was, and the number is still that of the line that made it. The optimised build stores the lower half of a
/// register that has the 9 above it, which can as well be one number of the two: the last write has no function that computed it there.
#[test]
fn a_number_whose_neighbour_was_replaced_is_the_one_that_was_made() {
    for (program, by) in [(retrace_guest::BESIDE, Some("beside::first")), (retrace_guest::BESIDE_O, None)] {
        for numbers in ["replaced 4 0 0", "replaced 4 3 2"] {
            let text = is_from(program, numbers, "FIRST", "5", &["4"]);
            assert_eq!(maker(&text), by, "{program} {numbers}\n{text}");
        }
    }
}

/// A function that sets the second of three numbers in a register made nothing of the first, whatever it put there: `bfi` for a number, and a mask for a 0. In the
/// optimised build it was said to have computed the first.
#[test]
fn a_number_whose_neighbour_in_the_middle_was_replaced_was_not_computed_there() {
    for program in BUILDS {
        for mode in ["setmid", "ninemid", "zeromid"] {
            for numbers in ["4 0 0", "4 3 2"] {
                let text = is_from(program, &format!("{mode} {numbers}"), "FIRST", "5", &["4"]);
                assert!(matches!(maker(&text), None | Some("beside::first")), "{program} {mode} {numbers}\n{text}");
            }
        }
    }
}

/// The line that made a number did not make its upper part: 8 is no product of 700 and 3, which is 2100. The line that took the part is named with the number.
#[test]
fn the_upper_part_of_a_number_was_not_computed_where_the_number_was() {
    for (args, value, of, marker) in [
        ("high 700 3", "8", "bits 8 to 31 of 2100", "HIGH"), ("top 70001 700", "747", "bits 16 to 31 of 49000700", "TOP"),
        // The same product of two numbers that are in the code: it was said to have made the 8.
        ("highof 0", "8", "bits 8 to 31 of 2100", "HIGH"),
    ] {
        let (text, _) = explained(retrace_guest::BESIDE, &args.split(' ').collect::<Vec<_>>());
        assert_eq!(maker(&text), None, "{args}\n{text}");
        assert!(says(&text, &format!("{value} is {of} at "), marker), "{args}\n{text}");
    }
    // Optimised, the word is not named where the part is taken: the line that made it follows.
    for (args, value, bits, marker, word) in [
        ("high 700 3", "8", "bits 8 to 31", "HIGH", "2100 was computed from 2 values"), ("top 70001 700", "747", "bits 16 to 31", "TOP", "49000700 was computed from 2 values"),
        ("highof 0", "8", "bits 8 to 31", "HIGH", "2100 was computed from constants in the code"),
    ] {
        let (text, _) = explained(retrace_guest::BESIDE_O, &args.split(' ').collect::<Vec<_>>());
        assert_eq!(maker(&text), None, "{args}\n{text}");
        assert!(says(&text, &format!("{value} is {bits} of a longer value at "), marker), "{args}\n{text}");
        assert!(says(&text, &format!("{word} at "), "PRODUCT"), "{args}\n{text}");
    }
    // A division by 8 is one of its own, or in the optimised build a shift by three bits, whose result begins inside the lowest byte: `product` was named for it.
    let (text, _) = explained(retrace_guest::BESIDE, &["eight", "700", "3"]);
    assert!(maker(&text) == Some("beside::of_eight") && says(&text, "262 was computed from 2100 ", "OF_EIGHT"), "{text}");
    let (text, _) = explained(retrace_guest::BESIDE_O, &["eight", "700", "3"]);
    assert!(maker(&text).is_none() && says(&text, "262 is bits 3 to 31 of 2100 at ", "OF_EIGHT"), "{text}");
}

/// Zeros below a number don't say that it was put up there. The function that left them there with a mask, or put them there by a shift of another length, was said
/// to have made what a second one took out: 5 of 0x50000, and 5 * 256 of 5 << 16.
#[test]
fn a_part_above_zeros_was_not_computed_where_the_zeros_were_made() {
    for (args, value, of, marker) in [("page 110779 3", "5", "bits 16 to 63 of 327680", "PAGE"), ("fraction 5 1", "1280", "bits 8 to 63 of 327680", "FRACTION")] {
        let (text, _) = explained(retrace_guest::BESIDE, &args.split(' ').collect::<Vec<_>>());
        assert_eq!(maker(&text), None, "{args}\n{text}");
        assert!(says(&text, &format!("{value} is {of} at "), marker), "{args}\n{text}");
    }
    // Optimised, the word is not named where the part is taken. Of the one the line that made it follows, of the other the answer ends.
    let (text, _) = explained(retrace_guest::BESIDE_O, &["page", "110779", "3"]);
    assert_eq!(maker(&text), None, "{text}");
    assert!(says(&text, "5 is bits 16 to 63 of a longer value at ", "PAGE"), "{text}");
    let made = format!("beside.rs:{}:", line_with("n & !0xffff"));
    assert!(text.lines().any(|l| l.starts_with("retrace:   327680 was computed from 2 values at ") && l.ends_with(&made)), "{text}");
    let (text, _) = explained(retrace_guest::BESIDE_O, &["fraction", "5", "1"]);
    assert_eq!(maker(&text), None, "{text}");
    assert!(says(&text, "1280 is bits 8 to 63 of a longer value at ", "FRACTION"), "{text}");
    assert!(!text.contains(" was computed from "), "{text}");
    assert!(text.lines().any(|l| l == "retrace:   could not follow it further: 1280 may have been a number of its own in a longer value"), "{text}");
}

fn taken_out_from_above(program: &str) {
    for (numbers, value, inputs) in [("4 3 2", "5", ["3", "2"]), ("0 3 2", "5", ["3", "2"])] {
        let text = is_from(program, &format!("got {numbers}"), "SECOND", value, &inputs);
        assert_eq!(maker(&text), Some("beside::second"), "{program} {numbers}\n{text}");
    }
}

#[test]
#[ignore = "optimised, a number that came in a register with others is followed to where it was taken out and no further"]
fn a_number_that_was_taken_out_from_above_another_is_followed_in_optimised_code() { taken_out_from_above(retrace_guest::BESIDE_O); }

/// A function that takes the second of two numbers out of their register returns it as it was.
#[test]
fn a_number_that_was_taken_out_from_above_another_was_not_computed_there() {
    taken_out_from_above(retrace_guest::BESIDE);
    // Optimised, the function and its line are said and no inputs are listed. The ignored row above asks for them.
    for numbers in ["4 3 2", "0 3 2"] {
        let (text, _) = explained(retrace_guest::BESIDE_O, &["got"].into_iter().chain(numbers.split(' ')).collect::<Vec<_>>());
        assert_eq!(maker(&text), Some("beside::second"), "{numbers}\n{text}");
        assert!(says(&text, "computed in beside::second ", "SECOND"), "{numbers}\n{text}");
        assert!(!text.contains(" was computed from "), "{numbers}\n{text}");
    }
    for program in BUILDS {
        // A 0 that another function put there: nothing was computed where it was taken out, and it is no part of the number that lies below it. The optimised
        // build knows the 0, and `main` puts it there itself. It was said to be computed in the function that took it out.
        let (text, _) = explained(program, &["gotzero", "4", "3", "2"]);
        assert_eq!(maker(&text), (program == retrace_guest::BESIDE).then_some("_beside_empty"), "{program}\n{text}");
    }
}

/// Of another program's change to a mapped file only the bytes that differ are recorded: a child that stores 500 over a 0 changes two of the four, and one that stores 65538 over a 1 the first and
/// the third. The number is its, and it was not `written in parts`, with the others left by `mmap`.
#[test]
fn a_number_that_another_program_stored_in_a_mapped_file_is_all_its_own() {
    for program in BUILDS {
        for args in [["mapped", "0", "500"], ["mappedcopied", "0", "500"], ["mapped", "1", "65538"], ["mappedcopied", "1", "65538"]] {
            let (text, _) = said_of(program, &args);
            let by: Vec<&str> = text.lines().filter(|l| l.contains("last write: another program changed the file, seen after wait4 on thread 0, (")).collect();
            assert!(matches!(by[..], [l] if l.ends_with(')')), "{program} {args:?}: all of it, and once\n{text}");
            assert!(["in parts", "last written by", "does not cover"].iter().all(|w| !text.contains(w)), "{program} {args:?}\n{text}");
        }
    }
}

/// A part that the program stored itself after that is its own, and the other part the other program's.
#[test]
fn a_number_whose_upper_half_the_program_stored_after_another_is_still_followed_in_parts() {
    for program in BUILDS {
        let (text, _) = said_of(program, &["mappedhalf", "0", "500"]);
        assert!(names(&text, "OWN_HALF") && text.contains("to the high 2 of the 4 bytes of the number"), "{program}\n{text}");
        assert!(text.contains("the low 2 bytes were last written by another program, seen after wait4 on thread 0, (") && text.contains("it was written in parts"), "{program}\n{text}");
    }
}
