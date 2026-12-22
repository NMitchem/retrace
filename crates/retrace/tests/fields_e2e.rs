//! M67: `explain` on a value that shares a register or a word with others, or that the code has at an address. The programs are the modes of
//! `retrace-guest/rs/fields.rs`, in both builds, with two parts in C.
//!
//! Each row pins all of the answer that follows the copies: `origin.steps`, and every line of a source file that the text names.
mod util;

use serde_json::{json, Value};

/// What `explain` says of the failing assert of a mode: the text from the line that says what `left` is, and the operand of the JSON.
struct Answer { text: Vec<String>, op: Value }

fn lldb_runs() -> bool {
    let lldb = std::process::Command::new("/usr/bin/lldb").arg("--version").stdin(std::process::Stdio::null()).output();
    lldb.is_ok_and(|o| o.status.success() && o.stdout.starts_with(b"lldb-"))
}

/// `None`, with a line that says so, without an lldb, which `explain` asks for the operand's type.
fn explained(program: &str, mode: &str) -> Option<Answer> {
    if !lldb_runs() {
        util::announce(&format!("SKIPPED fields {mode}: lldb did not run. This gate did NOT run."));
        return None;
    }
    let (run, trace) = util::record_dynamic_args(program, &[mode]);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script", "explain"], &[], 300);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    std::fs::remove_file(&trace).unwrap();
    let json: Value = serde_json::from_str(String::from_utf8_lossy(&r.stdout).lines().next().unwrap()).unwrap();
    let said = |l: &str| ["retrace:   left is ", "retrace:   left was "].iter().any(|s| l.starts_with(s));
    let text = json["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).skip_while(|l| !said(l)).collect();
    Some(Answer { text, op: json["panics"][0]["operand"].clone() })
}

/// The line of `file`, a source of the fixture (`rs/fields.rs`), that has the comment `marker`.
fn marker_line(file: &str, marker: &str) -> u64 {
    let source = std::fs::read_to_string(format!("{}/../retrace-guest/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.ends_with(&format!("// {marker}"))).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{marker} is on lines {found:?} of {file}") };
    line as u64
}

impl Answer {
    fn text(&self) -> String { self.text.join("\n") }

    /// `origin.steps` in words: the kind and the value of each, and what it was computed from.
    fn steps(&self) -> Vec<String> {
        self.op["origin"]["steps"].as_array().into_iter().flatten().map(|s| {
            let from: Vec<&str> = s["inputs"].as_array().into_iter().flatten().map(|i| i["value"].as_str().unwrap()).collect();
            format!("{} {}{}", s["kind"].as_str().unwrap(), s["value"].as_str().or(s["text"].as_str()).unwrap(), if from.is_empty() { String::new() } else { format!(" from {}", from.join(", ")) })
        }).collect()
    }

    /// The lines of `file` that the text names, in its order, but for `ask:`.
    fn lines_of(&self, file: &str) -> Vec<u64> {
        let named = format!("{file}:");
        self.text.iter().filter(|l| !l.starts_with("retrace:   ask: ")).flat_map(|l| l.split(named.as_str()).skip(1))
            .map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect()
    }

    /// The lines of each of `origin.steps`, which are of rs/fields.rs or of its parts in C.
    fn lines_of_steps(&self) -> Vec<Vec<u64>> {
        self.op["origin"]["steps"].as_array().into_iter().flatten().map(|s| s["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect()).collect()
    }

    /// That the last step is of `kind` and in `function`, with `read_in`, where it is given, as the function that read it there; and that the text says `line`,
    /// once, with the function that read it, which is where the step is, under it.
    fn is_in_the_code_of(&self, kind: &str, function: &str, read_in: Option<&str>, line: &str) {
        let step = self.op["origin"]["steps"].as_array().and_then(|s| s.last()).unwrap_or_else(|| panic!("no step:\n{}", self.text()));
        assert_eq!((step["kind"].as_str(), step["function"].as_str(), step["read_in"].as_str()), (Some(kind), Some(function), read_in), "{step}");
        assert_eq!(step["lines"], serde_json::json!([]), "no line of the program's made it: {step}");
        let at: Vec<usize> = (0..self.text.len()).filter(|&i| self.text[i] == line).collect();
        let &[at] = at.as_slice() else { panic!("{line:?} once:\n{}", self.text()) };
        let (n, k, reader) = (&step["position"][0], &step["position"][1], read_in.unwrap_or(function));
        assert_eq!(self.text[at + 1], format!("retrace:     in {reader} on thread 0, ({n}, {k})"), "{}", self.text());
    }
}

/// A comparison chose the value, in a unit that is optimised and tuned for gdb, which does not say so. The comparison's instruction has the line of the
/// statement before it, where the value never was, so no line is given for it: the store's own is the only one of the file.
#[test]
fn a_unit_that_does_not_say_whether_it_is_optimised_gives_a_comparison_no_line() {
    let Some(a) = explained(retrace_guest::FIELDS, "pick") else { return };
    assert_eq!(a.lines_of("fields_pick.c"), [marker_line("c/fields_pick.c", "PICKED")], "{}", a.text());
    assert_eq!(a.steps(), ["constant 6"], "{}", a.text());
}

/// A constant that is read through a reference is in the function that made the reference, and not in the one that read it there.
#[test]
fn a_constant_behind_a_reference_is_in_the_function_that_has_it() {
    let Some(a) = explained(retrace_guest::FIELDS, "same") else { return };
    assert_eq!(a.steps(), ["constant 201"], "{}", a.text());
    a.is_in_the_code_of("constant", "fields::main", Some("fields::same"), "retrace:   201 is a constant in the code of fields::main");
}

/// And so is an entry of a table.
#[test]
fn an_entry_of_a_table_behind_a_reference_is_in_the_function_that_has_it() {
    let Some(a) = explained(retrace_guest::FIELDS, "entry") else { return };
    assert_eq!(a.steps(), ["table 201"], "{}", a.text());
    a.is_in_the_code_of("table", "fields::main", Some("fields::at"), "retrace:   201 was read from a table in the code of fields::main");
}

/// Optimised, the function that reads the entry makes the table's address itself, and is no other one than the one that has it.
#[test]
fn an_entry_of_a_table_that_its_reader_has_is_said_to_be_in_it() {
    let Some(a) = explained(retrace_guest::FIELDS_O, "entry") else { return };
    assert_eq!(a.steps(), ["table 201"], "{}", a.text());
    a.is_in_the_code_of("table", "fields::at", None, "retrace:   201 was read from a table in the code of fields::at");
}

/// Two functions made the address: neither is said to have the value, and the one that read it is named for that. Optimised, the index is no number any more.
#[test]
fn an_entry_whose_address_two_functions_made_is_only_said_to_be_read() {
    for (program, kind, said) in [(retrace_guest::FIELDS, "table", "was read from a table in"), (retrace_guest::FIELDS_O, "constant", "is a constant, read in")] {
        let Some(a) = explained(program, "apart") else { return };
        assert_eq!(a.steps(), [format!("{kind} 201")], "{}", a.text());
        a.is_in_the_code_of(kind, "fields::at", Some("fields::at"), &format!("retrace:   201 {said} fields::at"));
    }
}

/// The digits of a number that was parsed are no numbers: '3' is 51, which is what the assert expected of the sum, and nothing says so of the two.
#[test]
fn a_character_is_not_the_number_the_assert_expected() {
    let Some(a) = explained(retrace_guest::FIELDS, "commas") else { return };
    assert_eq!(a.steps(), ["computed 50 from 49, 55, 51, 51"], "{}", a.text());
    assert!(!a.text().contains("the value the assert expected"), "{}", a.text());
    assert!(a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().all(|i| i["expected"] == false), "{}", a.op);
}

/// A letter that was made a capital was made of the letter, which is in the program's own string: no branch decided it.
fn upper(program: &str) {
    let Some(a) = explained(program, "upper") else { return };
    assert_eq!(a.steps(), ["computed 'O' from 'o'"], "{}", a.text());
    let line = marker_line("rs/fields.rs", "UPPER");
    let said: Vec<&String> = a.text.iter().filter(|l| l.starts_with("retrace:   'O' was computed from 'o' at ")).collect();
    assert!(matches!(said.as_slice(), [l] if l.ends_with(&format!("rs/fields.rs:{line}"))), "{}", a.text());
    let input = &a.op["origin"]["steps"][0]["inputs"][0];
    assert_eq!((&input["constant"], input["function"].as_str(), input["read_in"].as_str()), (&Value::Bool(true), Some("fields::main"), Some("<str>::to_uppercase")), "{input}");
}
#[test] fn a_capital_was_made_of_the_letter_in_the_debug_build() { upper(retrace_guest::FIELDS); }
#[test] fn a_capital_was_made_of_the_letter_in_the_optimised_build() { upper(retrace_guest::FIELDS_O); }

/// Nothing is added where a zero is that the code put in the array, by a vector register or not: the line of the subtraction is the answer.
fn pending(program: &str) {
    let Some(a) = explained(program, "pending") else { return };
    assert_eq!(a.steps(), ["computed 99 from 500, 401"], "{}", a.text());
    let line = marker_line("rs/fields.rs", "BALANCE");
    let said: Vec<&String> = a.text.iter().filter(|l| l.starts_with("retrace:   99 was computed from 2 values at ")).collect();
    assert!(matches!(said.as_slice(), [l] if l.ends_with(&format!("rs/fields.rs:{line}:"))), "line {line}:\n{}", a.text());
}
#[test] fn an_added_zero_of_an_array_the_code_cleared_is_no_computation_in_the_debug_build() { pending(retrace_guest::FIELDS); }
#[test] fn an_added_zero_of_an_array_the_code_cleared_is_no_computation_in_the_optimised_build() { pending(retrace_guest::FIELDS_O); }

/// An optimised build puts both numbers in registers and takes one by a select, which hands on the constant: the comparison is not the answer, and nor is the
/// other number.
#[test]
fn a_constant_that_a_select_took_is_the_answer() {
    let Some(a) = explained(retrace_guest::FIELDS_O, "answered") else { return };
    assert_eq!(a.steps(), ["constant 503"], "{}", a.text());
    a.is_in_the_code_of("constant", "fields::answered", None, "retrace:   503 is a constant in the code of fields::answered");
    assert!(!a.text().contains("could not follow"), "{}", a.text());
}

const BOTH: [(&str, &str); 2] = [("debug", retrace_guest::FIELDS), ("optimised", retrace_guest::FIELDS_O)];

/// A member of a C bitfield, which shares both of its bytes with the members beside it: those were made of other numbers, and none of them is named.
#[test]
fn a_member_of_a_bitfield_is_followed_without_those_beside_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "kind") else { return };
        assert_eq!(a.steps(), ["constant 5"], "{build}: {}", a.text());
        a.is_in_the_code_of("constant", "_kind_of", None, "retrace:   5 is a constant in the code of _kind_of");
    }
}

/// With a system call between its store and its load the word has to be followed through memory, where a write of a member is a write of the whole word. Nothing
/// says that the bits taken out of it are a member and not those of one number, so no line is named.
#[test]
fn a_member_of_a_bitfield_that_was_in_memory_stops_and_says_so() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "crossed") else { return };
        assert_eq!((a.steps(), a.op["origin"]["stopped"].as_str()), (vec![], Some("it shares a byte with another value")), "{build}: {}", a.text());
        assert_eq!(a.text.iter().filter(|l| *l == "retrace:   could not follow it further: it shares a byte with another value").count(), 1, "{build}: {}", a.text());
    }
}

/// A number that C takes the lowest bits off is one number, which one addition made, and is followed as one.
#[test]
fn a_number_that_loses_bits_is_not_taken_for_a_bitfield() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "eighth") else { return };
        assert_eq!(a.steps()[..2], ["computed 5 from 42", "computed 42 from 40"], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[..2], [[marker_line("c/fields_kind.c", "EIGHTH")], [marker_line("rs/fields.rs", "EIGHTHFROM")]], "{build}: {}", a.text());
    }
}

/// A struct of three fields in one register: the field beside `code` was computed from a 6, which is not what 500 was made of.
#[test]
fn a_field_is_not_made_of_the_field_beside_it_in_a_register() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "status") else { return };
        assert_eq!(a.steps(), ["constant 500"], "{build}: {}", a.text());
        a.is_in_the_code_of("constant", "fields::status", None, "retrace:   500 is a constant in the code of fields::status");
    }
}

/// The same of two halves of a register: the sum in the upper one is no part of the 7 in the lower one.
#[test]
fn a_constant_in_the_lower_half_of_a_register_is_not_the_sum_beside_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "lower") else { return };
        assert_eq!(a.steps(), ["constant 7"], "{build}: {}", a.text());
        a.is_in_the_code_of("constant", "fields::paired", None, "retrace:   7 is a constant in the code of fields::paired");
    }
}

/// A field that was computed in its own place of a register: 1 was added at bit 16. The addition is the step that the text names. An optimised build gives that
/// instruction the line of the function's end, where the struct is put together, and the lines of the step have the statement's as well.
fn computed_in_its_place(mode: &str, steps: &[&str], value: &str, line: &str, end: &str) {
    for ((build, program), lines) in BOTH.into_iter().zip([&[line][..], &[line, end]]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!(a.steps(), steps, "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], lines.iter().map(|l| marker_line("rs/fields.rs", l)).collect::<Vec<_>>(), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["size"].as_u64().unwrap_or(1), 1, "{build}: the field is a byte");
        let (said, line) = (format!("retrace:   {value} at "), format!("rs/fields.rs:{}", marker_line("rs/fields.rs", lines[lines.len() - 1])));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(&said) && l.ends_with(&line)).count(), 1, "{build}: {said}..{line}: {}", a.text());
    }
}

/// And the other field of that struct, through memory: 7 is made of the 6, and not of the 500.
#[test]
fn a_field_that_was_computed_is_made_of_its_own_input() { computed_in_its_place("level", &["computed 7 from 6"], "7 was computed from 6", "LEVEL", "STATED"); }

/// The month is put in one word with the year and the day, which are no inputs of it.
#[test]
fn a_field_that_was_added_to_in_its_word_has_one_input() { computed_in_its_place("date", &["computed 6 from 4", "constant 4"], "6 was computed from 4", "MONTH", "DATED"); }

/// One of the four numbers of an address, all of which are put in one register: it was parsed from its own two digits, and the other numbers' are not its. In
/// the optimised build the standard library's code is a part of `main`, and has no line of the program's.
#[test]
fn an_octet_was_parsed_from_its_own_digits() {
    let line = |a: &Answer| a.text.iter().find(|l| l.starts_with("retrace:   parsed from the text ")).cloned();
    let Some(a) = explained(retrace_guest::FIELDS, "octet") else { return };
    assert_eq!(a.steps(), ["parsed 44"], "{}", a.text());
    let said = line(&a).unwrap();
    assert!(said.starts_with("retrace:   parsed from the text \"44\" in fields::main at ") && said.ends_with(&format!("rs/fields.rs:{}", marker_line("rs/fields.rs", "OCTET"))), "{said}");
    let Some(a) = explained(retrace_guest::FIELDS_O, "octet") else { return };
    assert_eq!(a.steps(), ["parsed 44", "constant '4'"], "{}", a.text());
    assert_eq!(line(&a).as_deref(), Some("retrace:   parsed from the text \"44\" in fields::main"), "{}", a.text());
}

/// The first step of a mode is `value`, computed from one input at the first of `lines`, which are all the step has in either build. Of the input in the debug build, and in the optimised one: its value, how the text has
/// it, and what the JSON says it is the bottom of.
fn computed_from(mode: &str, value: &str, lines: [&[&str]; 2], inputs: [(&str, &str, Value); 2]) {
    for (((build, program), lines), (input, said, of)) in BOTH.into_iter().zip(lines).zip(inputs) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!(a.steps()[0], format!("computed {value} from {input}"), "{build}: {}", a.text());
        let lines: Vec<u64> = lines.iter().map(|l| marker_line("rs/fields.rs", l)).collect();
        assert_eq!(a.lines_of_steps()[0], lines, "{build}: {}", a.text());
        let (start, end) = (format!("retrace:   {value} was computed from {said} at "), format!("rs/fields.rs:{}", lines[0]));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(&start) && l.ends_with(&end)).count(), 1, "{build}: {start}..{end}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["of"], of, "{build}: {}", a.op);
    }
}

/// A sum of which only the lowest byte is followed, 201 of 457, is made of 500 less 43. An input is as wide as what is followed of it, unless something shows
/// that all of the word it was in is one number: the 500 was stored by itself in the debug build, and was copied with others in the optimised one, where its
/// lowest byte, 244, is the input, and is said to be that of the 500.
#[test]
fn a_number_that_was_made_shorter_is_followed_to_the_sum_it_was() {
    computed_from("cast", "201", [&["TOTAL"]; 2], [("500", "500", Value::Null), ("244", "244, the low byte of 500,", json!({"value": "500", "size": 8}))]);
}

/// Rust has no field of less than a byte, so four bits of a word are the program's arithmetic on it. Optimised, the word was put together of digits by an `orr`,
/// as a struct is of its fields, and the input is the byte that has the four bits: 201, of 457.
#[test]
fn bits_that_rust_takes_out_of_a_number_are_computed_from_it() {
    computed_from("digit", "9", [&["DIGIT"]; 2], [("457", "457", Value::Null), ("201", "201, the low byte of 457,", json!({"value": "457", "size": 4}))]);
}

/// A member that one instruction set in its place, `orr w8, w8, #0x10` for 1 at bit 4, is the 1 that the program has, wherever in the word it is.
#[test]
fn a_member_that_was_set_in_its_place_is_the_number_the_program_has() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "nextkind") else { return };
        assert_eq!(a.steps(), ["computed 2 from 1"], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps(), [["ONEKIND", "NEXTKIND"].map(|l| marker_line("c/fields_kind.c", l))], "{build}: {}", a.text());
        assert_eq!(a.lines_of("fields_kind.c"), [marker_line("c/fields_kind.c", "NEXTKIND"); 2], "{build}: {}", a.text());
    }
}

/// A block that one vector register copied is no word: a member of the bitfield in it was taken out of the 4 bytes that a general register had of it, and ends
/// the chase as it does without the copy. What is a number of its own there is followed.
#[test]
fn a_member_of_a_bitfield_in_a_block_that_was_copied_stops_and_says_so() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "block") else { return };
        assert_eq!((a.steps(), a.op["origin"]["stopped"].as_str()), (vec![], Some("it shares a byte with another value")), "{build}: {}", a.text());
        let Some(a) = explained(program, "rest") else { return };
        assert_eq!(a.steps()[0], "computed 10 from 9", "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line("c/fields_kind.c", "REST")], "{build}: {}", a.text());
    }
}

/// A struct that is passed in one register looks the same as a number that loses its upper half, so its lowest field is said to be the low bytes of the word:
/// 2025, the 11th of April. Both builds pass it so.
#[test]
fn the_lowest_field_of_a_struct_in_a_register_is_said_to_be_the_low_bytes_of_it() {
    let word = (11 << 24 | 4 << 16 | 2025).to_string();
    let input = ("2025", format!("2025, the low 2 bytes of {word},"), json!({"value": word, "size": 4}));
    computed_from("year", "2026", [&["YEAR"]; 2], [(input.0, &input.1, input.2.clone()), (input.0, &input.1, input.2.clone())]);
}

/// And so is each of several inputs, where the text lists them. That the assert expected 2025 is said of the year, before the word it is in; nothing knows what
/// it expected in the optimised build.
#[test]
fn each_of_several_inputs_is_said_to_be_the_low_bytes_of_its_word() {
    let words = [11 << 24 | 4 << 16 | 2025, 2 << 24 | 1 << 16 | 1970].map(|w: u32| w.to_string());
    for (build, program) in BOTH {
        let Some(a) = explained(program, "years") else { return };
        assert_eq!(a.steps()[0], "computed 3995 from 2025, 1970", "{build}: {}", a.text());
        let inputs = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap();
        for ((input, value), word) in inputs.iter().zip(["2025", "1970"]).zip(&words) {
            assert_eq!(input["of"], json!({"value": word, "size": 4}), "{build}: {input}");
            let is_expected = build == "debug" && value == "2025";
            assert_eq!(input["expected"], is_expected, "{build}: {input}");
            let expected = if is_expected { ", the value the assert expected" } else { "" };
            let said = format!("retrace:     {value} (2 bytes at {}){expected}, the low 2 bytes of {word}", input["address"].as_str().unwrap());
            assert_eq!(a.text.iter().filter(|l| **l == said).count(), 1, "{build}: {said}: {}", a.text());
        }
    }
}

/// A field that is higher up in the register is shown by itself, as nothing takes it for a number that lost bits.
#[test]
fn a_field_that_is_not_the_lowest_in_a_register_is_shown_by_itself() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "months") else { return };
        assert_eq!(a.steps()[0], "computed 5 from 4, 1", "{build}: {}", a.text());
        for input in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap() {
            assert_eq!(input["of"], Value::Null, "{build}: {input}");
            let said = format!("retrace:     {} (1 bytes at {})", input["value"].as_str().unwrap(), input["address"].as_str().unwrap());
            assert_eq!(a.text.iter().filter(|l| **l == said).count(), 1, "{build}: {said}: {}", a.text());
        }
    }
}

/// Two fields in one constant, 0xb04 for 4 and 11: the lower one is said to be the low byte of it, and the higher one is shown by itself. The debug build stores
/// each by itself.
#[test]
fn a_field_of_a_constant_is_said_to_be_the_low_byte_of_it_where_it_is() {
    for (mode, step, inputs) in [("major", "computed 5 from 4, 1", [("4", Some("2820")), ("1", Some("513"))]), ("minor", "computed 13 from 11, 2", [("11", None), ("2", None)])] {
        for (build, program) in BOTH {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps(), [step], "{mode} {build}: {}", a.text());
            for (input, (value, word)) in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().zip(inputs) {
                let word = word.filter(|_| build == "optimised");
                assert_eq!(input["of"], word.map_or(Value::Null, |w| json!({"value": w, "size": 4})), "{mode} {build}: {input}");
                let said = format!("retrace:     {value}, a constant in the code of fields::main{}", word.map_or(String::new(), |w| format!(", the low byte of {w}")));
                assert_eq!(a.text.iter().filter(|l| **l == said).count(), 1, "{mode} {build}: {said}: {}", a.text());
            }
        }
    }
}

/// Whether a word was one number is asked of the code that stored it. A budget that is spent on the way to that is the reason the chase stops, in C, where the
/// word could have been a bitfield, and in Rust, where the part could have been shown.
#[test]
fn a_budget_spent_asking_what_a_word_was_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED fields a_budget_spent_asking_what_a_word_was: lldb did not run. This gate did NOT run."); }
    for (mode, said) in [("eighth", "retrace:   5 was computed from 42 at "), ("digit", "retrace:   9 was computed from 457 at ")] {
        let (run, trace) = util::record_dynamic_args(retrace_guest::FIELDS, &[mode]);
        assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
        let path = trace.to_str().unwrap();
        let text = util::explain_under(path, util::budgets_around(path, said).0);
        std::fs::remove_file(&trace).unwrap();
        assert_eq!(text.iter().filter(|l| l.starts_with(util::TOO_FAR_LINE)).count(), 1, "{mode}: {}", text.join("\n"));
        assert!(!text.iter().any(|l| l.contains("shares a byte") || l.contains(" was computed from ")), "{mode}: {}", text.join("\n"));
    }
}

/// Of a value computed from one input, the line is that of the first operation that changed the input, and not of the store that put it, right, beside the
/// others of its register. `markers` are the lines in the debug build and in the optimised one.
fn changed_at(mode: &str, step: &str, said: &str, file: &str, markers: [&str; 2]) {
    for ((build, program), marker) in BOTH.into_iter().zip(markers) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!(a.steps()[0], step, "{build}: {}", a.text());
        let (start, end) = (format!("retrace:   {said}"), format!("/{file}:{}", marker_line(file, marker)));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(&start) && l.ends_with(&end)).count(), 1, "{build}: {start}..{end}: {}", a.text());
    }
}
#[test]
fn the_line_is_of_the_operation_that_changed_a_member_of_a_bitfield() {
    changed_at("risen", "computed 64 from 5", "64 was computed from 5", "c/fields_kind.c", ["RISEN"; 2]);
}
/// The optimised build gives the addition the line of the function's end, where the struct is put together.
#[test]
fn the_line_is_of_the_operation_that_changed_a_byte_among_others() {
    changed_at("green", "computed 72 from 6", "72 was computed from 6", "rs/fields.rs", ["GREENER", "GREENED"]);
}
