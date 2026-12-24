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
fn explained(program: &str, mode: &str) -> Option<Answer> { explained_with(program, mode, &[]).map(|(a, _)| a) }

/// The same with `env` for the debugger, and what that wrote to stderr.
fn explained_with(program: &str, mode: &str, env: &[(&str, &str)]) -> Option<(Answer, String)> {
    if !lldb_runs() {
        util::announce(&format!("SKIPPED fields {mode}: lldb did not run. This gate did NOT run."));
        return None;
    }
    let (run, trace) = util::record_dynamic_args(program, &[mode]);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script", "explain"], env, 300);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    std::fs::remove_file(&trace).unwrap();
    let json: Value = serde_json::from_str(String::from_utf8_lossy(&r.stdout).lines().next().unwrap()).unwrap();
    let said = |l: &str| ["retrace:   left is ", "retrace:   left was "].iter().any(|s| l.starts_with(s));
    let text = json["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).skip_while(|l| !said(l)).collect();
    Some((Answer { text, op: json["panics"][0]["operand"].clone() }, r.stderr))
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

    /// `origin.steps` in words: the kind and the value of each, and what it was computed from, with `constants` last where there were some that are not listed.
    fn steps(&self) -> Vec<String> {
        self.op["origin"]["steps"].as_array().into_iter().flatten().map(|s| {
            let unlisted = (s["unlisted_constants"] == true).then_some("constants");
            let from: Vec<&str> = s["inputs"].as_array().into_iter().flatten().map(|i| i["value"].as_str().unwrap()).chain(unlisted).collect();
            format!("{} {}{}", s["kind"].as_str().unwrap(), s["value"].as_str().or(s["text"].as_str()).unwrap(), if from.is_empty() { String::new() } else { format!(" from {}", from.join(", ")) })
        }).collect()
    }

    /// The lines of `file` that the text names, in its order, but for `ask:`.
    fn lines_of(&self, file: &str) -> Vec<u64> {
        let named = format!("{file}:");
        self.text.iter().filter(|l| !l.starts_with("retrace:   ask: ")).flat_map(|l| l.split(named.as_str()).skip(1))
            .map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect()
    }

    /// The line that the text names in the one statement that starts with `said`.
    fn line_said(&self, said: &str) -> u64 {
        let found: Vec<&str> = self.text.iter().filter_map(|l| l.strip_prefix("retrace:   ")?.strip_prefix(said)).collect();
        let &[one] = found.as_slice() else { panic!("{said:?} once:\n{}", self.text()) };
        one.trim_end_matches(':').rsplit(':').next().and_then(|line| line.parse().ok()).unwrap_or_else(|| panic!("no line: {one}"))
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

/// A statement of the answer: how it starts, and the line it names, by its file and the marker there, where it names one.
type Said<'a> = (&'a str, Option<(&'a str, &'a str)>);

const RS: &str = "rs/fields.rs";
const C: &str = "c/fields_kind.c";

/// A statement of a row, or a step, as `build` says it: `[700, 3]` stands for constants that a debug build lists. An optimised one has numbers of the compiler's among them,
/// so it lists none, and has `words` there.
fn in_build(build: &str, said: &str, words: &str) -> String {
    match said.split_once('[').and_then(|(before, rest)| Some((before, rest.split_once(']')?))) {
        Some((before, (list, after))) => format!("{before}{}{after}", if build.ends_with("optimised") { words } else { list }),
        None => said.to_string(),
    }
}
fn steps_in<const N: usize>(build: &str, steps: [&str; N]) -> [String; N] { steps.map(|step| in_build(build, step, "constants")) }

/// That the answer ends with these statements, and has no others between them.
fn ends_with(a: &Answer, build: &str, said: &[Said]) {
    let is = |l: &&String| l.starts_with("retrace:   last write: ") || l.starts_with("retrace:   could not ") || l.starts_with("retrace:   ") && !l.starts_with("retrace:    ") && !l.starts_with("retrace:   left ")
        && [" was computed from ", " is a constant", " is bits ", " is bit ", " is the low "].iter().any(|w| l.contains(w));
    let all: Vec<&String> = a.text.iter().filter(is).collect();
    assert!(all.len() >= said.len(), "{build}: {}", a.text());
    for (l, (start, at)) in all[all.len() - said.len()..].iter().zip(said) {
        let start = in_build(build, start, "constants in the code");
        let rest = l["retrace:   ".len()..].strip_prefix(&start).unwrap_or_else(|| panic!("{build}: {l:?} does not say {start:?}: {}", a.text()));
        let named = at.map(|(file, marker)| format!("{file}:{}", marker_line(file, marker)));
        let place = rest.split(" on thread ").next().unwrap().trim_end_matches(':');
        match named {
            Some(named) => assert!(place.starts_with(" at ") && place.ends_with(&format!("/{named}")), "{build}: {l:?} is not at {named}: {}", a.text()),
            None => assert_eq!(rest, "", "{build}: {l:?}: {}", a.text()),
        }
    }
}

/// The statements of a mode, the same in both builds.
fn says(mode: &str, said: &[Said]) {
    for (build, program) in BOTH {
        let Some(a) = explained(program, mode) else { return };
        ends_with(&a, &format!("{mode} {build}"), said);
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

/// A member of a C bitfield, which shares both of its bytes with the members beside it: those were made of other numbers, and none of them is named. The code
/// has the 5 in its place, as 80.
#[test]
fn a_member_of_a_bitfield_is_followed_without_those_beside_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "kind") else { return };
        assert_eq!(a.steps(), ["constant 5"], "{build}: {}", a.text());
        a.is_in_the_code_of("constant", "_kind_of", None, "retrace:   5 is bits 4 to 11 of 80, a constant in the code of _kind_of");
        let step = &a.op["origin"]["steps"][0];
        assert_eq!((&step["of"], &step["bits"]), (&json!({"value": "80", "size": 4}), &json!([4, 11])), "{build}: {step}");
    }
}

/// With a system call between its store and its load the word has to be followed through memory, where a write of a member is a write of the whole word. The
/// member was taken out of it, which is said, and its last write is the one that made its bits, and not the later one that read them there and put them back.
#[test]
fn a_member_of_a_bitfield_that_was_in_memory_is_followed_to_the_write_of_its_own_bits() {
    says("crossed", &[("5 is bits 4 to 11 of 172113", Some((C, "KINDIN"))), ("last write: _fill", Some((C, "FILLKIND"))), ("5 is bits 4 to 11 of 80, a constant in the code of _fill", None)]);
}

/// A number that C takes the lowest bits off: the line that took them is said, and the number is followed, which another line made.
#[test]
fn a_number_that_loses_bits_is_followed_by_those_that_are_left() {
    says("eighth", &[("5 is bits 3 to 31 of 42", Some((C, "EIGHTH"))), ("last write: fields::main", Some((RS, "EIGHTHFROM"))), ("42 was computed from [40]", Some((RS, "EIGHTHFROM")))]);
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
        assert_eq!(a.steps(), steps.iter().map(|step| in_build(build, step, "constants")).collect::<Vec<_>>(), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], lines.iter().map(|l| marker_line("rs/fields.rs", l)).collect::<Vec<_>>(), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["size"].as_u64().unwrap_or(1), 1, "{build}: the field is a byte");
        let (said, line) = (format!("retrace:   {} at ", in_build(build, value, "constants in the code")), format!("rs/fields.rs:{}", marker_line("rs/fields.rs", lines[lines.len() - 1])));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(&said) && l.ends_with(&line)).count(), 1, "{build}: {said}..{line}: {}", a.text());
    }
}

/// And the other field of that struct, through memory: 7 is made of the 6, and not of the 500.
#[test]
fn a_field_that_was_computed_is_made_of_its_own_input() { computed_in_its_place("level", &["computed 7 from [6]"], "7 was computed from [6]", "LEVEL", "STATED"); }

/// The month is put in one word with the year and the day, which are no inputs of it.
#[test]
fn a_field_that_was_added_to_in_its_word_has_one_input() { computed_in_its_place("date", &["computed 6 from 4", "constant 4"], "6 was computed from 4", "MONTH", "DATED"); }

/// One of the four numbers of an address, all of which are put in one register: it was parsed from its own two digits, and the other numbers' are not its. The
/// standard library made it, and what put it beside them later did not.
#[test]
fn an_octet_was_parsed_from_its_own_digits() {
    for ((build, program), steps) in BOTH.into_iter().zip([&["parsed 44"][..], &["parsed 44", "constant '4'"]]) {
        let Some(a) = explained(program, "octet") else { return };
        assert_eq!(a.steps(), steps, "{build}: {}", a.text());
        let said = a.text.iter().find(|l| l.starts_with("retrace:   parsed from the text ")).unwrap();
        assert!(said.starts_with("retrace:   parsed from the text \"44\" in <core::net::parser::Parser>::read_ipv4_addr, called from fields::main at ")
            && said.ends_with(&format!("/{RS}:{}", marker_line(RS, "OCTET"))), "{build}: {said}");
    }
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

/// A sum of which only the lowest byte was kept, 201 of 457, is said to be that, and 457 is 500 less 43. The optimised build subtracts in four bytes, as it does
/// where a shorter number lies beside others, so nothing says that all of the 457 is one number: its lowest byte is followed on, to that of the 500.
#[test]
fn a_number_that_was_made_shorter_is_said_to_be_the_low_byte_of_the_sum() {
    let sums = [("457 was computed from 500", "computed 457 from 500"), ("201 was computed from constants in the code", "computed 201 from constants")];
    for ((build, program), (said, step)) in BOTH.into_iter().zip(sums) {
        let Some(a) = explained(program, "cast") else { return };
        ends_with(&a, build, &[(said, Some((RS, "TOTAL")))]);
        assert!(a.text.iter().any(|l| l.starts_with("retrace:   201 is the low byte of 457 at ")), "{build}: {}", a.text());
        assert_eq!(a.steps(), ["part 201", step], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps(), [[marker_line(RS, "SHORTER")], [marker_line(RS, "TOTAL")]], "{build}: {}", a.text());
    }
}

/// Four bits of a word in Rust, which are taken out of it as C takes a member of a bitfield.
#[test]
fn bits_that_rust_takes_out_of_a_number_are_said_to_be_some_of_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "digit") else { return };
        assert_eq!(a.steps()[0], "part 9", "{build}: {}", a.text());
        let step = &a.op["origin"]["steps"][0];
        assert_eq!((&step["of"], &step["bits"]), (&json!({"value": "457", "size": 4}), &json!([0, 3])), "{build}: {step}");
        assert_eq!(a.lines_of_steps()[0], [marker_line(RS, "DIGIT")], "{build}: {}", a.text());
        let (start, end) = ("retrace:   9 is bits 0 to 3 of 457 at ", format!("/{RS}:{}", marker_line(RS, "DIGIT")));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(start) && l.ends_with(&end)).count(), 1, "{build}: {}", a.text());
    }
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

/// A block that one vector register copied is no word: a member of the bitfield in it was taken out of the 4 bytes that a general register had of it. It is
/// followed through the copy to its own write, and so is what is a number of its own there.
#[test]
fn a_member_of_a_bitfield_in_a_block_that_was_copied_is_followed_to_its_own_write() {
    says("block", &[("6 was computed from 5, bits 4 to 11 of 172113,", Some((C, "COPIEDKIND"))), ("last write: _fill", Some((C, "FILLKIND"))), ("5 is bits 4 to 11 of 80, a constant in the code of _fill", None)]);
    for (build, program) in BOTH {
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

/// A field that is higher up in the register is said by its bits.
#[test]
fn a_field_that_is_not_the_lowest_in_a_register_is_said_by_its_bits() {
    let words = [11 << 24 | 4 << 16 | 2025, 2 << 24 | 1 << 16 | 1970].map(|w: u32| w.to_string());
    for (build, program) in BOTH {
        let Some(a) = explained(program, "months") else { return };
        assert_eq!(a.steps()[0], "computed 5 from 4, 1", "{build}: {}", a.text());
        for (input, word) in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().zip(&words) {
            assert_eq!((&input["of"], &input["bits"]), (&json!({"value": word, "size": 4}), &json!([16, 23])), "{build}: {input}");
            let said = format!("retrace:     {} (1 bytes at {}), bits 16 to 23 of {word}", input["value"].as_str().unwrap(), input["address"].as_str().unwrap());
            assert_eq!(a.text.iter().filter(|l| **l == said).count(), 1, "{build}: {said}: {}", a.text());
        }
    }
}

/// Two fields in one constant, 0xb04 for 4 and 11, which the optimised build has: neither the word nor the fields are named where they were calculated with. The debug build
/// stores each by itself, and has them all.
#[test]
fn a_field_of_a_constant_is_no_part_of_a_word_that_the_program_has() {
    for (mode, step, inputs) in [("major", "computed 5 from [4, 1]", ["4", "1"]), ("minor", "computed 13 from [11, 2]", ["11", "2"])] {
        for (build, program) in BOTH {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps(), steps_in(build, [step]), "{mode} {build}: {}", a.text());
            let all = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap();
            assert_eq!(all.len(), if build == "debug" { 2 } else { 0 }, "{mode} {build}: {}", a.op);
            for (input, value) in all.iter().zip(inputs) {
                assert_eq!((&input["of"], &input["bits"]), (&Value::Null, &Value::Null), "{mode} {build}: {input}");
                let said = format!("retrace:     {value}, a constant in the code of fields::main");
                assert_eq!(a.text.iter().filter(|l| **l == said).count(), 1, "{mode} {build}: {said}: {}", a.text());
            }
        }
    }
}

/// A store of a whole word is asked whether it only put back the bits that are followed. A budget that is spent on the way to that is the reason the chase stops.
#[test]
fn a_budget_spent_asking_what_a_store_did_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED fields a_budget_spent_asking_what_a_store_did: lldb did not run. This gate did NOT run."); }
    for (mode, said) in [("crossed", "retrace:   last write: _fill at "), ("packed", "retrace:   last write: fields::Packed::set_kind at ")] {
        let (run, trace) = util::record_dynamic_args(retrace_guest::FIELDS, &[mode]);
        assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
        let path = trace.to_str().unwrap();
        let text = util::explain_under(path, util::budgets_around(path, said).0);
        std::fs::remove_file(&trace).unwrap();
        assert_eq!(text.iter().filter(|l| l.starts_with(util::TOO_FAR_LINE)).count(), 1, "{mode}: {}", text.join("\n"));
        assert!(!text.iter().any(|l| l.contains("share a byte") || l.starts_with(said)), "{mode}: {}", text.join("\n"));
    }
}

/// Of a value computed from one input, the line is that of the last operation that changed it, wherever it lay beside others of its register before. `markers` are the lines in the
/// debug build and in the optimised one.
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
    changed_at("risen", "computed 64 from 5", "64 was computed from 5", "c/fields_kind.c", ["TIMES"; 2]);
}
#[test]
fn the_line_is_of_the_operation_that_changed_a_byte_among_others() {
    changed_at("green", "computed 72 from 6", "72 was computed from 6", "rs/fields.rs", ["WIDE"; 2]);
}

/// A constant of the code is not one number because the build is not optimised: the program has four bytes in this one, and 129 is the third.
#[test]
fn a_byte_of_a_constant_is_the_input_and_not_the_constant() {
    for ((build, program), function) in BOTH.into_iter().zip(["fields::teal", "fields::main"]) {
        let Some(a) = explained(program, "teal") else { return };
        let constant = format!("129 is bits 16 to 23 of 4286676992 (-8290304 as i32), a constant in the code of {function}");
        ends_with(&a, build, &[("128 was computed from 129, bits 16 to 23 of 4286676992 (-8290304 as i32),", Some((RS, "BLUE"))), ("last write: fields::main", Some((RS, "TEAL"))), (&constant, None)]);
        // It takes 1 from two members at once, and 65408 is no number of the program's.
        if build == "optimised" {
            assert_eq!(a.steps(), ["computed 128 from 129", "constant 129"], "{build}: {}", a.text());
            assert!(!a.text().contains("65408"), "{build}: {}", a.text());
        }
        a.is_in_the_code_of("constant", function, None, &format!("retrace:   {constant}"));
    }
}

/// The same of a debug build, where it is still said.
#[test]
#[ignore = "65408 is said in a debug build until Task 5o's sign rule is joined"]
fn a_number_that_two_members_make_in_a_register_is_not_said_in_the_debug_build() {
    let Some(a) = explained(retrace_guest::FIELDS, "teal") else { return };
    assert!(!a.text().contains("65408"), "{}", a.text());
}

/// 14 was added to the last byte of the word, by an instruction whose constant is in a register, as 14 << 24. The year in the lower half is not made of it.
#[test]
fn a_constant_that_is_added_to_a_higher_field_is_no_input_of_a_lower_one() {
    let word = (25 << 24 | 4 << 16 | 2025u32).to_string();
    let input = ("2025", format!("2025, the low 2 bytes of {word},"), json!({"value": word, "size": 4}));
    computed_from("due", "2026", [&["YEAR"]; 2], [(input.0, &input.1, input.2.clone()), (input.0, &input.1, input.2.clone())]);
    let Some(a) = explained(retrace_guest::FIELDS_O, "due") else { return };
    assert_eq!(a.steps(), ["computed 2026 from 2025", "constant 2025"], "{}", a.text());
}

/// Four equal bytes are made by one multiplication, by 0x01010101: each of them is the byte that was multiplied, and is no sum of the four.
#[test]
fn a_byte_that_was_put_in_a_word_four_times_is_that_byte() {
    says("gray", &[("8 was computed from 7, bits 16 to 23 of 117901063,", Some((RS, "BRIGHTER"))), ("last write: fields::main", Some((RS, "GRAYS"))), ("7 was computed from [6]", Some((RS, "GRAY")))]);
}

/// The last of four bytes is a constant that an instruction set in its place. Optimised, that is an `orr` of 0xff000000.
#[test]
fn a_byte_that_the_code_set_beside_computed_ones_is_the_codes() {
    for (program, said) in [(retrace_guest::FIELDS, "255 is a constant in the code of fields::opaque"), (retrace_guest::FIELDS_O, "255 is bits 24 to 31 of 4278190080 (-16777216 as i32), a constant in the code of fields::opaque")] {
        let Some(a) = explained(program, "alpha") else { return };
        assert_eq!(a.steps(), ["constant 255"], "{}", a.text());
        a.is_in_the_code_of("constant", "fields::opaque", None, &format!("retrace:   {said}"));
    }
}

/// The upper part of a number: the line that took it out is said, and the number it was taken from, and the code has the number and not the part. Where a
/// division was one, in the debug build, the number was an input of it.
#[test]
fn the_upper_part_of_a_number_is_taken_out_of_it_at_its_own_line() {
    says("red", &[("51 is bits 16 to 23 of 3368601", Some((RS, "RED"))), ("last write: fields::main", Some((RS, "REDFROM"))), ("51 is bits 16 to 23 of 3368601, a constant in the code of fields::main", None)]);
    says("tall", &[("7 is bits 32 to 63 of 30064771081", Some((RS, "TALL"))), ("last write: fields::main", Some((RS, "TALLFROM"))), ("7 is bits 32 to 63 of 30064771081, a constant in the code of fields::main", None)]);
    let [divided, shifted] = [retrace_guest::FIELDS, retrace_guest::FIELDS_O].map(|program| explained(program, "hundreds"));
    let (Some(divided), Some(shifted)) = (divided, shifted) else { return };
    ends_with(&divided, "debug", &[("1 was computed from 500", Some((RS, "HUNDREDS"))), ("last write: fields::main", Some((RS, "HUNDREDSFROM"))), ("500 is a constant in the code of fields::main", None)]);
    ends_with(&shifted, "optimised", &[("1 is bits 8 to 31 of 500", Some((RS, "HUNDREDS"))), ("last write: fields::main", Some((RS, "HUNDREDSFROM"))), ("1 is bits 8 to 31 of 500, a constant in the code of fields::main", None)]);
}

/// Fields that Rust code packs in a word by hand: the last write of one is its own setter, and not a later one that read the word and put it back with another
/// field changed, by bits and by whole bytes. Optimised, a load of the one byte takes nothing out of the word.
#[test]
fn a_field_that_is_packed_by_hand_was_written_by_its_own_setter() {
    says("packed", &[("last write: fields::Packed::set_kind", Some((RS, "SETKIND"))), ("5 is a constant in the code of fields::main", None)]);
    says("tinted", &[("last write: fields::Packed::set_green", Some((RS, "SETGREEN"))), ("6 is a constant in the code of fields::main", None)]);
    let Some(a) = explained(retrace_guest::FIELDS, "packed") else { return };
    assert_eq!((a.steps(), a.lines_of_steps()[0].clone()), (vec!["part 5".into(), "constant 5".into()], vec![marker_line(RS, "GETKIND")]), "{}", a.text());
}

/// Two members of one word that are added are two inputs, each with its own bits.
#[test]
fn two_members_of_a_word_that_are_added_are_two_inputs() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "added") else { return };
        ends_with(&a, build, &[("6 was computed from 2 values", Some((C, "ADDED")))]);
        assert_eq!(a.steps(), ["computed 6 from 1, 5"], "{build}: {}", a.text());
        for (input, bits) in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().zip([[0, 3], [4, 11]]) {
            assert_eq!((&input["of"], &input["bits"]), (&json!({"value": "172113", "size": 4}), &json!(bits)), "{build}: {input}");
        }
    }
}

/// The other bits of a byte were changed twice before it was copied. No line of those is one that the bit was taken out at, or was made at, and none is named.
/// Optimised, the code has the byte in a word of four.
#[test]
fn a_change_of_the_other_bits_of_a_number_is_not_named() {
    // The type of the bit is in the debug info of the optimised build alone, and says that the byte has no sign.
    let changed = |byte| [(byte, Some((RS, "LASTBIT"))), ("last write: fields::main", Some((RS, "FLIPCOPY")))];
    let from: [&[Said]; 2] = [&[("last write: fields::main", Some((RS, "FLIPPEDFROM"))), ("1 is bit 0 of 255, a constant in the code of fields::main", None)],
                              &[("1 is bit 8 of 151518981, a constant in the code of fields::main", None)]];
    for ((build, program), from) in BOTH.into_iter().zip(from) {
        let Some(a) = explained(program, "flipped") else { return };
        ends_with(&a, build, &[&changed(if build == "debug" { "1 is bit 0 of 253 (-3 as i8)" } else { "1 is bit 0 of 253" })[..], from].concat());
    }
}

/// An optimised build copies numbers of the code sixteen bytes at a time, and the block has them side by side: what is known of one is that it is in there.
#[test]
fn a_number_that_was_copied_in_a_block_of_the_code_is_said_to_be_in_one() {
    for ((build, program), last) in BOTH.into_iter().zip(["71234 is a constant in the code of fields::main", "71234 is in a block of constants in the code of fields::main"]) {
        let Some(a) = explained(program, "words") else { return };
        assert_eq!(a.steps(), ["computed 71235 from 71234", "constant 71234"], "{build}: {}", a.text());
        assert!(a.text.iter().any(|l| l == &format!("retrace:   {last}")), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][1]["block"], if build == "debug" { Value::Null } else { Value::Bool(true) }, "{build}: {}", a.op);
    }
}

/// Three times a number is it and twice it, of one register: one input, of which all the bits were used up to the ones that are followed.
#[test]
fn a_byte_of_a_number_that_was_read_twice_has_one_input() {
    says("thrice", &[("11 was computed from 1000", Some((RS, "THRICE"))), ("last write: fields::main", Some((RS, "THRICEFROM"))), ("1000 is a constant in the code of fields::main", None)]);
}

/// The remainder by 8 of a number below 0 is made of all of it. Optimised, the last three bits are taken of it and of what it negates to, and its sign says which.
#[test]
fn a_remainder_of_a_negative_number_is_no_part_of_it() {
    // The last step picks one of the two there, and optimised code has no line of its own for that.
    for (build, program) in BOTH {
        let Some(a) = explained(program, "modulo") else { return };
        let (made, at) = if build == "debug" { ("-1 was computed from -1888569993", Some((RS, "MODULO"))) } else { ("-1 was computed from -1888569993 in fields::modulo", None) };
        ends_with(&a, build, &[(made, at), ("last write: fields::main", Some((RS, "MODULOFROM"))), ("-1888569993 is a constant in the code of fields::main", None)]);
    }
}

/// A constant whose address was read from memory: nothing says which function has it, and it is a constant all the same, as the program can't write to its code.
/// Optimised, the function that is handed the address is handed the number instead, and the one that calls it reads it.
#[test]
fn a_constant_whose_address_came_from_memory_is_a_constant_that_was_read() {
    for (program, reader) in [(retrace_guest::FIELDS, "fields::same"), (retrace_guest::FIELDS_O, "fields::main")] {
        let Some(a) = explained(program, "handed") else { return };
        assert_eq!(a.steps(), ["constant 201"], "{}", a.text());
        a.is_in_the_code_of("constant", reader, Some(reader), &format!("retrace:   201 is a constant, read in {reader}"));
    }
}

/// A build without optimisation can keep the 0 that a negation is a subtraction from in the function's frame. It is a number of the code's, and the negation has one
/// input, which is followed.
#[test]
fn a_negation_has_one_input() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "negated") else { return };
        assert_eq!(a.steps(), steps_in(build, ["computed 4294967213 from 83", "computed 83 from [80]"]), "{build}: {}", a.text());
        ends_with(&a, build, &[("4294967213 was computed from 83", Some((RS, "NEGATED"))), ("last write: fields::more", Some((RS, "NEGATEDFROM"))), ("83 was computed from [80]", Some((RS, "NEGATEDFROM")))]);
    }
}

/// A bit of a number that an optimised build repeats over sixteen bytes by one instruction: 0 is no constant of the code's, and the number that it is a bit of is.
#[test]
fn a_bit_of_a_number_that_the_code_repeats_is_said_to_be_of_it() {
    for ((build, program), last) in BOTH.into_iter().zip(["0 is bit 0 of 76, a constant in the code of fields::eight", "0 is bit 0 of 76, in a block of constants in the code of fields::eight"]) {
        let Some(a) = explained(program, "repeated") else { return };
        assert_eq!(a.steps().last().map(String::as_str), Some("constant 0"), "{build}: {}", a.text());
        assert!(a.text.iter().any(|l| l == &format!("retrace:   {last}")), "{build}: {}", a.text());
    }
}

/// All bits but the last of a number below 0, which is half of a number of the code's: the line that took the half out is named, and not the function that has the
/// number, where nothing was computed.
#[test]
fn half_of_a_constant_is_said_at_the_line_that_took_it_out() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "signed") else { return };
        assert_eq!(a.steps(), steps_in(build, ["computed -57570 from 2147454863", "computed 2147454863 from [-28785]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps(), [[marker_line(RS, "TWICE")], [marker_line(RS, "HALFBELOW")]], "{build}: {}", a.text());
        let of: Vec<_> = a.op["origin"]["steps"].as_array().unwrap().iter().map(|s| s["inputs"][0]["of"]["value"].clone()).collect();
        assert_eq!(of, if build == "debug" { [json!("-28785"), json!("-1886413407")] } else { [json!("-28785"), Value::Null] }, "{build}: {}", a.op);
    }
}

const CUTS: &str = "rs/cuts.rs";
const BOTH_CUTS: [(&str, &str); 2] = [("debug", retrace_guest::CUTS), ("optimised", retrace_guest::CUTS_O)];

/// The statements that the answer of a mode of rs/cuts.rs ends with, the same in both builds.
fn cut(mode: &str, said: &[Said]) {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, mode) else { return };
        ends_with(&a, &format!("{mode} {build}"), said);
    }
}

/// A cast and a mask that dropped the upper bytes of a number: the part is said to be one of the number, at their own line, and the number is what the chase goes on with.
#[test]
fn a_number_that_a_cast_cut_is_said_at_the_cast_and_followed_whole() {
    cut("short", &[("13395 is the low 2 bytes of 210003", Some((CUTS, "SHORT"))), ("last write: cuts::fill", Some((CUTS, "FILL"))), ("210003 was computed from [2 values]", Some((CUTS, "FILL")))]);
}
#[test]
fn a_number_that_a_mask_cut_is_said_at_the_mask_and_followed_whole() {
    // The debug build has the mask in the copy that ends at the store of the product.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "masked") else { return };
        let mut said = [("52 is the low byte of 2100", Some((CUTS, "MASKED"))), ("last write: cuts::fill", Some((CUTS, "FILL"))), ("2100 was computed from [2 values]", Some((CUTS, "FILL")))];
        if build == "debug" { said.swap(0, 1); }
        ends_with(&a, build, &said);
    }
}

/// 4148 and 52 have the same last byte, which is all that has to be followed of 52: the operation that made one of the other changed only what is above it.
#[test]
fn an_operation_that_changed_what_is_above_the_last_byte_made_the_number() {
    for (mode, line) in [("flipped", "FLIPPED"), ("cleared", "CLEARED"), ("minus", "MINUS")] {
        cut(mode, &[("52 was computed from 4148", Some((CUTS, line))), ("last write: cuts::fill", Some((CUTS, "FILL"))), ("4148 was computed from [2 values]", Some((CUTS, "FILL")))]);
    }
}

/// A cast that is put straight into a struct in a register: the instruction puts the neighbour in the place of the number's upper half.
#[test]
fn a_number_that_was_cut_as_it_was_put_in_a_struct_is_said_at_the_struct() {
    for (mode, line) in [("pack", "PACK"), ("packhi", "PACKHI")] {
        cut(mode, &[("223695 is the low 4 bytes of 12885125583", Some((CUTS, line))), ("12885125583 was computed from 2 values", Some((CUTS, "MADE")))]);
    }
    cut("parts", &[("13395 is the low 2 bytes of 210003", Some((CUTS, "PARTS"))), ("210003 was computed from 2 values", Some((CUTS, "MADE")))]);
}

/// The same instruction where the upper half was another member, made apart: that was replaced, and the number was copied.
#[test]
fn a_member_whose_neighbour_was_set_was_copied() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sethi") else { return };
        assert_eq!(a.steps()[..1], steps_in(build, ["computed 8 from [5]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(CUTS, "BOTH")], "{build}: {}", a.text());
        assert!(!a.lines_of(CUTS).contains(&marker_line(CUTS, "SETHI")), "{build}: {}", a.text());
    }
}

/// A store of one byte, of a product and of a sum of two bytes: what it left out is said at its line, and what the number is, one or the other, is said after it.
#[test]
fn a_store_of_the_last_byte_is_said_to_have_stored_that() {
    cut("keep8", &[("52 is the low byte of 2100", Some((CUTS, "KEEP8"))), ("2100 was computed from 2 values", Some((CUTS, "MADE")))]);
    cut("sum8", &[("44 is the low byte of 300", Some((CUTS, "SUM8"))), ("300 was computed from 2 values", Some((CUTS, "SUM8")))]);
}

/// An input's value, and what it is as a number with a sign where nothing tells.
type Signed = (String, Option<String>);

/// The inputs of the first computed step of a mode of rs/cuts.rs.
fn operands(program: &str, mode: &str, line: &str) -> Option<(Answer, Vec<Signed>)> {
    let a = explained(program, mode)?;
    let steps = a.op["origin"]["steps"].as_array().cloned().unwrap_or_default();
    let step = steps.iter().find(|s| s["kind"] == "computed").unwrap_or_else(|| panic!("{}", a.text()));
    assert_eq!(step["lines"][0]["line"], marker_line(CUTS, line), "{}", a.text());
    let inputs = step["inputs"].as_array().unwrap().iter().map(|i| (i["value"].as_str().unwrap().to_string(), i["as_signed"].as_str().map(String::from))).collect();
    Some((a, inputs))
}

/// A number of which the first bit is set is shown as the instruction took it, or both ways where nothing tells.
#[test]
fn an_operand_has_the_sign_that_the_instruction_gave_it() {
    let one = |v: &str| (v.to_string(), None);
    for (build, program) in BOTH_CUTS {
        let Some((a, of)) = operands(program, "divu", "DIVU") else { return };
        assert_eq!(of, [one("3000000000"), one("7")], "{build}: {}", a.text());
        let Some((a, of)) = operands(program, "divi", "DIVI") else { return };
        assert_eq!(of, [one("-1294967296"), one("-7")], "{build}: {}", a.text());
        let Some((a, of)) = operands(program, "sum", "SUM") else { return };
        // The type of the sum is in the debug info of the optimised build alone.
        let (first, said) = if build == "debug" { (("3000000000".to_string(), Some("-1294967296".to_string())), "3000000000 (-1294967296 as i32)") } else { (one("-1294967296"), "-1294967296") };
        assert_eq!(of, [first, one("2000000000")], "{build}: {}", a.text());
        assert!(a.text().contains(&format!("{said} (4 bytes at ")), "{build}: {}", a.text());
    }
}

/// Bytes that a program puts together in another order than they lie in: they are listed in the order of the number, and the word as an optimised build loads it, which
/// nobody wrote, is not shown.
#[test]
fn a_number_of_bytes_in_another_order_was_computed_from_the_bytes() {
    for (build, program) in BOTH_CUTS {
        let Some((a, of)) = operands(program, "turned", "TURNED") else { return };
        assert_eq!(of.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>(), ["0", "0", "1", "44"], "{build}: {}", a.text());
        let Some((a, of)) = operands(program, "next", "NEXT") else { return };
        assert_eq!(of, [("300".to_string(), None)], "{build}: {}", a.text());
        assert!(a.text().contains("301 was computed from 300, put together of 4 places in memory, at "), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["pieces"].as_array().map(Vec::len), Some(4), "{build}: {}", a.op);
    }
}

/// A load of one byte of a product, which the optimised build has in `main`. The debug build loads all of it, and `main` stores the byte.
#[test]
fn a_load_of_the_last_byte_is_said_to_have_read_that() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "loaded") else { return };
        ends_with(&a, build, &[("2100 was computed from 2 values", Some((CUTS, "MADE")))]);
        assert_eq!(a.steps(), ["part 52", "computed 2100 from 700, 3"], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(CUTS, "READ")], "{build}: {}", a.text());
        assert!(!a.text().contains("computed in"), "{build}: neither line is known to have made 52: {}", a.text());
    }
}

/// A number that is found in a text was cut between the formatter and the product.
#[test]
fn a_number_in_a_text_that_was_cut_is_said_at_the_cut_and_followed_whole() {
    cut("written", &[("223695 is the low 4 bytes of 12885125583", Some((CUTS, "PACK"))), ("12885125583 was computed from 2 values", Some((CUTS, "MADE")))]);
}

/// The last byte of a product of four bytes, whose operands were read whole: the product is what is followed.
#[test]
fn a_byte_of_a_product_of_four_bytes_is_one_of_it() {
    cut("byte", &[("52 is the low byte of 2100", Some((CUTS, "BYTE"))), ("2100 was computed from 2 values", Some((CUTS, "TIMES")))]);
}

/// A lower half that was widened with its sign is another number than the half: only the half is said to be one.
#[test]
fn a_half_that_was_widened_with_its_sign_is_the_one_that_is_a_part() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "signed") else { return };
        assert!(a.text().contains("18446744073709551609 was computed from -7, the low 4 bytes of 8589934585, at "), "{build}: {}", a.text());
        assert!(!a.text().contains("18446744073709551609 is the low"), "{build}: {}", a.text());
    }
}

/// A word of two numbers that was counted up is not said to be one: its lower half is followed, with the word beside it. A part has no sign.
#[test]
fn a_word_that_was_counted_up_can_be_two_numbers() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "bumped") else { return };
        assert!(a.text().contains("retrace:   5 was computed from 4, the low 4 bytes of 12884901892, at "), "{build}: {}", a.text());
        assert!(!a.text().contains("12884901893 was computed"), "{build}: {}", a.text());
    }
}

/// The upper part of a number: it is said to be that at the line that took it, and the number is followed. The line that made the number never had the part.
#[test]
fn the_upper_part_of_a_number_is_one_of_it() {
    for (mode, steps, line) in [("upper", ["part 8", "computed 2100 from [700, 3]"], "UPPER"), ("top", ["part 747", "computed 49000700 from [70001, 700]"], "TOP")] {
        for (build, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps(), steps_in(build, steps), "{mode} {build}: {}", a.text());
            assert_eq!(a.lines_of_steps(), [[marker_line(CUTS, line)], [marker_line(CUTS, "TIMES")]], "{mode} {build}: {}", a.text());
            assert!(a.text().contains(if mode == "top" { "747 is bits 16 to 31 of 49000700 at " } else { "8 is bits 8 to 31 of 2100 at " }), "{mode} {build}: {}", a.text());
        }
    }
}

/// A second member that was taken out of a register was a number of its own there.
#[test]
fn a_second_member_that_was_taken_out_was_copied() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "second") else { return };
        assert_eq!(a.steps()[..1], steps_in(build, ["computed 7 from [6]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(CUTS, "BOTH")], "{build}: {}", a.text());
    }
}

/// A mask that clears the lowest bits calculates with all of the number.
#[test]
fn a_number_whose_lowest_bits_were_cleared_is_followed_whole() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "evened") else { return };
        assert_eq!(a.steps()[..2], steps_in(build, ["computed 4 from 7", "computed 7 from [9, 2]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[..2], [[marker_line(CUTS, "EVENED")], [marker_line(CUTS, "LESS")]], "{build}: {}", a.text());
        assert!(a.text().contains("4 was computed from 7 at "), "{build}: {}", a.text());
        // Beside another number, where the code has both in one register, it is named with that.
        let Some(a) = explained(program, "evenlow") else { return };
        assert_eq!(a.steps()[..2], steps_in(build, ["computed 8 from 9", "computed 9 from [6]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[..2], [[marker_line(CUTS, "EVENLOW")], [marker_line(CUTS, "BOTH")]], "{build}: {}", a.text());
        assert_eq!(a.text().contains("8 was computed from 9, the low 4 bytes of 30064771081, at "), build == "optimised", "{build}: {}", a.text());
    }
}

/// A number that was stored in 8 bytes, above which other members were then written: the word that has them all was made by no line, and to take the number out of it is a copy.
#[test]
fn a_word_that_was_written_in_parts_is_no_number() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "amid") else { return };
        assert_eq!(a.steps()[..2], steps_in(build, ["formatted 201", "computed 201 from [200]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[1], [marker_line(CUTS, "CODE")], "{build}: {}", a.text());
        assert!(!a.text().contains(" of 4295098569"), "{build}: {}", a.text());
    }
}

/// The upper part of a number whose lowest bit another line had set: that line changed nothing of the part, which was one of the number before that too, and that is said
/// before what made that number.
#[test]
fn the_upper_part_of_a_number_that_was_changed_below_it_is_followed_to_the_number() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "odd") else { return };
        assert_eq!(a.steps(), steps_in(build, ["part 8", "part 8", "computed 2100 from [700, 3]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps(), [vec![marker_line(CUTS, "UPPER")], vec![], vec![marker_line(CUTS, "TIMES")]], "{build}: {}", a.text());
        assert!(a.text().contains("8 is bits 8 to 31 of 2101 at ") && a.text().contains("8 is bits 8 to 31 of 2100\n"), "{build}: {}", a.text());
    }
}

/// A cast to half of the number's own width, and back: what it cut is said at its line.
#[test]
fn a_number_that_was_cast_to_half_of_its_width_is_followed_whole() {
    cut("cast", &[("223695 is the low 4 bytes of 12885125583", Some((CUTS, "CAST"))), ("last write: cuts::fill", Some((CUTS, "FILL"))), ("12885125583 was computed from [2 values]", Some((CUTS, "FILL")))]);
}

/// A number that was cut out of a sum of 8 bytes and widened again, with a 0 above it before the cut: the cut made the zeros of the wider one, and not what lay there.
#[test]
fn a_number_that_was_cut_and_widened_takes_nothing_from_the_field_above_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "wide") else { return };
        assert_eq!(a.steps()[..2], ["formatted 299", "computed 299 from 298"], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[1], [marker_line(CUTS, "BUMP")], "{build}: {}", a.text());
    }
}

/// A mask says how wide the number is whatever it cut off, and here that was a 0: the line that put the number below it calculated nothing.
#[test]
fn a_number_that_a_mask_took_out_takes_nothing_from_the_field_above_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "argb") else { return };
        assert_eq!(a.steps()[..2], steps_in(build, ["formatted 2100", "computed 2100 from [700, 3]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[1], [marker_line(CUTS, "TIMES")], "{build}: {}", a.text());
    }
}

/// A length of three bytes, the highest first, that is read with the byte before it and masked: it is made of its own three. The number that the mask took it out of was
/// one of the program's. In the optimised build one instruction turned the bytes round and nothing says that they were a number.
#[test]
fn a_number_in_three_bytes_that_were_turned_round_is_made_of_those() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "length") else { return };
        let steps = a.steps();
        assert_eq!((steps.first(), steps.last()), (Some(&"formatted 300".into()), Some(&"computed 300 from 0, 1, 44".into())), "{build}: {}", a.text());
        assert_eq!(steps.len(), if build == "debug" { 3 } else { 2 }, "{build}: {}", a.text());
        assert_eq!(a.text().contains("300 is the low 3 bytes of 117440812 at "), build == "debug", "{build}: {}", a.text());
        assert!(a.lines_of_steps()[1..].iter().all(|lines| lines[..] == [marker_line(CUTS, "LENGTH")]), "{build}: {}", a.text());
    }
}

/// The first step of a mode in each build is `step`, at `line`.
fn listed(mode: &str, step: &str, line: &str) -> Vec<(&'static str, Answer)> {
    let answers: Vec<_> = BOTH_CUTS.into_iter().filter_map(|(build, program)| Some((build, explained(program, mode)?))).collect();
    for (build, a) in &answers {
        assert_eq!(a.steps()[..1], steps_in(build, [step]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(CUTS, line)], "{build}: {}", a.text());
    }
    answers
}

/// The numbers of an array that is written in the code are what a sum over it is made of, whether a `for` loop goes through them or an iterator counts up to each. It was
/// said to be made of the 0 that the sum starts with. The optimised build adds up a sum over an array that it knows by itself. The length of the array went into a mean.
#[test]
fn a_sum_over_an_array_in_the_code_is_made_of_its_numbers() {
    let Some(a) = explained(retrace_guest::CUTS, "cost") else { return };
    assert_eq!((a.steps(), a.lines_of_steps()), (vec!["computed 3900 from 2, 450, 3, 1000".into()], vec![vec![marker_line(CUTS, "COST")]]), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS_O, "cost") else { return };
    assert_eq!(a.steps(), ["constant 3900"], "{}", a.text());
    for mode in ["total", "hidden"] { listed(mode, "computed 156 from [30, 41, 85]", "TOTAL"); }
    listed("mean", "computed 5 from [3, 3, 4, 8]", "MEAN");
}

/// What an instruction adds is in no list, and one that ran four times added 4: a list of the 0 that it was added to was no answer. A list of constants is given only
/// where it is whole.
#[test]
fn a_number_that_was_counted_up_has_no_list() {
    for (build, a) in listed("tries", "computed 4 from constants", "AGAIN") {
        assert!(a.text().contains("retrace:   4 was computed from constants in the code at "), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"], serde_json::json!([]), "{build}: {}", a.op);
    }
}

/// A number of a text in the code is of its digits, as one of a text in memory is, and not of the 10 that it was multiplied by. The text was written by nothing.
#[test]
fn a_number_of_a_text_in_the_code_was_parsed() {
    for (build, a) in listed("parsed", "parsed 30", "PARSED") {
        assert!(a.text().contains("retrace:   parsed from the text \"30\" in "), "{build}: {}", a.text());
        assert_eq!(a.steps().len(), 1, "{build}: {}", a.text());
    }
}

/// An index is none of the numbers that a number was made of: the entry of the table is, with what chose it. The chase goes on with the index, which is as often what
/// was wrong.
#[test]
fn an_entry_of_a_table_is_listed_with_what_chose_it() {
    for (build, a) in listed("price", "computed 255 from 85", "PRICE") {
        let entry = &a.op["origin"]["steps"][0]["inputs"][0];
        assert_eq!((&entry["table"], entry["function"].as_str(), entry["chosen_by"][0]["value"].as_str()), (&serde_json::json!(true), Some("cuts::price"), Some("2")), "{build}: {entry}");
        let said = format!("255 was computed from 85, an entry of a table in the code of cuts::price, chosen by 2 (8 bytes at {}), at ", entry["chosen_by"][0]["address"].as_str().unwrap());
        assert!(a.text().contains(&said), "{build}: {said}\n{}", a.text());
        assert_eq!(a.steps()[1..], ["constant 2"], "{build}: {}", a.text());
    }
}

/// What an entry is a part of is said right after it: `3, the low byte of 515, an entry of a table`, and not after its index.
#[test]
fn an_entry_that_is_a_part_says_so_before_its_index() {
    for (build, a) in listed("packed", "computed 9 from 3", "PACKED") {
        assert!(a.text().contains("9 was computed from 3, the low byte of 515, an entry of a table in the code of cuts::packed, chosen by 1 ("), "{build}: {}", a.text());
    }
}

/// Beside a number from memory the code's own are not listed, and where one was loaded from an array the line says that there was one.
#[test]
fn a_number_that_was_loaded_from_the_code_is_said_to_be_beside_one_from_memory() {
    for (build, a) in listed("above", "computed 100 from 10, constants", "ABOVE") {
        assert!(a.text().contains("retrace:   100 was computed from 10, and constants in the code, at "), "{build}: {}", a.text());
    }
}

/// Two numbers that were put together are one from there on: that line made it, and neither half's did. Some of its bits, across the edge of the two, are of both.
#[test]
fn a_number_that_was_put_together_of_two_was_made_there() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "joined") else { return };
        assert_eq!(a.steps(), ["computed 852688 from 10, 20"], "{build}: {}", a.text());
        assert_eq!(a.line_said("852688 was computed from 2 values at "), marker_line(CUTS, "JOINED"), "{build}: {}", a.text());
        let Some(a) = explained(program, "across") else { return };
        assert_eq!(a.steps(), ["part 53293", "computed 852688 from 10, 20"], "{build}: {}", a.text());
        // The optimised build has one function for this and for `ones`, which does it in three lines.
        let lines = [a.line_said("53293 is bits 4 to 31 of 852688 at "), a.line_said("852688 was computed from 2 values at ")];
        let ones = marker_line(CUTS, "ONES");
        assert!(lines == [marker_line(CUTS, "ACROSS"); 2] || build != "debug" && lines == [ones, ones - 1], "{build}: {}", a.text());
    }
}

/// A byte with zeros above it is not below 0, whatever sign the wider number has that it was made into.
#[test]
fn an_unsigned_byte_in_a_signed_number_is_shown_without_a_sign() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "positive") else { return };
        assert_eq!(a.steps(), if build == "debug" { vec!["part 191", "computed 447 from 9, 9"] } else { vec!["computed 191 from 9, 9"] }, "{build}: {}", a.text());
        // A multiplication by 257 has its low byte from the low byte of the other factor, and that can be shown as -46.
        let Some(a) = explained(program, "repeated") else { return };
        assert!(a.text().contains("213 is the low byte of 54741 at ") && !a.steps().iter().any(|s| s.contains('-')), "{build}: {}", a.text());
    }
}

/// A colour of three numbers, and eight bits from the middle of two of them: they are of the colour, which the program had, and not of as many of its bits as reach up to them.
#[test]
fn bits_across_two_fields_of_a_word_are_said_to_be_of_the_word() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "green") else { return };
        // Without optimisation the shift and the mask are two steps.
        let (steps, said) = if build == "debug" { (vec!["part 67", "part 820803"], "820803 is bits 4 to 31 of 13132850 at ") } else { (vec!["part 67"], "67 is bits 4 to 11 of 13132850 at ") };
        assert_eq!(a.steps(), [steps, vec!["computed 13132850 from 200, 100, 50"]].concat(), "{build}: {}", a.text());
        assert_eq!(a.line_said(said), marker_line(CUTS, "GREEN"), "{build}: {}", a.text());
        assert_eq!(a.line_said("13132850 was computed from 3 values at "), marker_line(CUTS, "COLOUR"), "{build}: {}", a.text());
    }
}

/// A byte in the code that has its highest bit set is a number of four bytes to the compiler, 4294967240 for 200, which the program doesn't have. The optimised build has
/// the 72 itself.
#[test]
fn a_byte_that_the_compiler_made_longer_is_shown_as_the_program_has_it() {
    let Some(a) = explained(retrace_guest::CUTS, "blue") else { return };
    assert_eq!(a.steps(), ["computed 72 from 200"], "{}", a.text());
    assert_eq!(a.line_said("72 was computed from 200 (-56 as i8), the value the assert expected, at "), marker_line(CUTS, "BLUE"), "{}", a.text());
    // One that a sum had whole, of which all of the result was followed, or its upper five bits.
    for (mode, value, marker) in [("later", "212", "LATER"), ("eighth8", "208", "EIGHTH8")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value} from 205")], "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from 205")), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
}

/// A product of two numbers of 4 bytes in 8 reads the sign of each at its own last bit, and an optimised build divides by 10 with one: -70 was said to be 4294967226.
#[test]
fn a_number_that_a_long_product_read_has_its_sign() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "tenth") else { return };
        assert_eq!(a.steps()[0], "computed -7 from -70", "{build}: {}", a.text());
        let Some(a) = explained(program, "long") else { return };
        assert_eq!(a.steps()[0], "computed -21 from -7, 3", "{build}: {}", a.text());
        assert!(!a.text().contains("42949672"), "{build}: {}", a.text());
    }
}

/// A number that lies under another one has as many bits as came there with those that are followed: 24 of a colour, and 12 of a page's. Its lowest 8 or 16 bits are no
/// number of the program's: 50 was said to be the low byte of 25650, and 12 to be of 188.
#[test]
fn a_number_under_another_one_is_shown_with_all_of_its_bits() {
    for (build, program) in BOTH_CUTS {
        // A debug build shifts the word down for the 67 first, and what that leaves is no number of the program's.
        for (mode, said, marker) in [("blue24", "50 is the low byte of 13132850 at ", "BLUE24"), ("nib12", "12 is bits 0 to 3 of 2748 at ", "NIB12"), ("mid24", "67 is bits 4 to 11 of 13132850 at ", "MID24")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(said), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// Less or more than one byte of a number in network order, and a byte of the lower of two numbers that were put side by side: the line that made the number made none of them.
#[test]
fn bits_of_a_number_are_not_said_to_be_computed_where_the_number_was() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, number, from, marker) in [("wirehi", "10", "112000000", "112000", "THOUSAND"), ("wiretwo", "4464", "70000", "70", "THOUSANDS"), ("lastbe", "208", "720", "20", "LOW16"), ("lastle", "208", "720", "20", "LOW16"),
                                                    ("under0", "208", "720", "20", "LOW16"), ("lastle0", "208", "720", "20", "LOW16"), ("lastbe0", "208", "720", "20", "LOW16"), ("inwire", "112", "70000", "70", "WIRELEN")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(&format!("retrace:   {value} was computed from {from}")), "{mode} {build}: {}", a.text());
            assert_eq!(a.steps()[0], format!("part {value}"), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{number} was computed from ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
        // The line that took it out is named, by a cast or by a load, whatever lies above the number, a 0 or 255.
        for (mode, said, marker) in [("under0", "208 is the low byte of 720 at ", "LOW8OF"), ("lastle0", "208 is the low byte of 720 at ", "LASTLE0"),
                                     ("lastbe0", "208 is the low byte of 720 at ", "LASTBE0"), ("lastbe", "208 is the low byte of 720 at ", "LASTBE"), ("bluele", "50 is the low byte of 13132850 at ", "BLUELE")] {
            let Some(a) = explained(program, mode) else { return };
            // An optimised build has the load of `t[i]`, the last thing that the function does, on the line that ends the function.
            let (line, load) = (marker_line(CUTS, marker), marker != "LOW8OF");
            assert!(a.line_said(said) == line || build == "optimised" && load && a.line_said(said) == line + 1, "{mode} {build}: {}", a.text());
        }
    }
}

/// Two numbers that were put side by side and stored are one from there on, for what reads and calculates with them as one: the line that counted it up made 55834581873, and
/// not a part of it.
#[test]
fn a_number_that_was_stored_in_two_halves_is_one_when_it_is_read() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "counted") else { return };
        assert_eq!(a.line_said("13631489 is bits 12 to 63 of 55834581873 at "), line("SHIFT12"), "{build}: {}", a.text());
        assert_eq!(a.line_said("55834581873 was computed from 55834581868 at "), line("PLUS5"), "{build}: {}", a.text());
        // Bits across the edge of two numbers are of neither, though the lower one, 65411, is below 0 in 2 bytes and the upper one has ones alone.
        let Some(a) = explained(program, "ones") else { return };
        assert!(!a.text().contains("268435448 is bits 4 to 31 of 65411"), "{build}: {}", a.text());
        let Some(a) = explained(program, "round8") else { return };
        assert_eq!(a.line_said("55834581872 was computed from 55834581868 at "), line("ROUND8"), "{build}: {}", a.text());
    }
}

/// What the check asks of a step is what that step had: a number that a load read is not in the register that the same load updates with its address, one that four loads read is
/// in none of them, a member of two bytes has lost the upper half that it was made with, and a mask makes the value on a line that adds, too, or a store of fewer bytes does.
#[test]
fn a_sentence_that_its_step_bears_out_is_printed() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        if build == "debug" {
            let Some(a) = explained(program, "upper16") else { return };
            assert!(a.steps()[0] == "part 253" && !a.text().contains("253 was computed from"), "{}", a.text());
            assert_eq!((a.line_said("253 is "), a.line_said("4294966576 (-720 as i32) was computed from ")), (line("UPPER16"), line("STEP16")), "{}", a.text());
        }
        for (mode, said, step, marker) in [("summed", "156 was computed from 3 values at ", "computed 156 from 30, 41, 85", "TOTAL"), ("quad", "309 was computed from 300 at ", "computed 309 from 300", "QUAD")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(sorted(&a.steps()[0]), sorted(step), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(said), line(marker), "{mode} {build}: {}", a.text());
        }
        // A store of fewer bytes cut the number, and a line that widened what was left made nothing of it.
        for (mode, part, sum, put) in [("clip8", ("-56", "the low byte of 456"), ("456", "300, 156", "CLIP8"), "CLIP8"), ("clip16", ("-31072", "the low 2 bytes of 100000"), ("100000", "20000, 5", "CLIP16"), "CLIP16"),
                                       ("clip1", ("-56", "the low byte of 456"), ("456", "152", "CLIP1"), "CLIP1"), ("clip8now", ("-56", "the low byte of 456"), ("456", "300, 156", "CLIP8"), "CLIP8"),
                                       ("clip8far", ("-56", "the low byte of 456"), ("456", "300, 156", "CLIPSUM"), "CLIPPUT")] {
            let Some(a) = explained(program, mode) else { return };
            // The optimised build adds 4 bytes and stores one, and only that one is followed: of 300 the 44, and the 156.
            let byte = build == "optimised" && mode.starts_with("clip8");
            let sum = if byte { ("-56", "44, 156", sum.2) } else { sum };
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), (format!("part {}", part.0).as_str(), sorted(&format!("computed {} from {}", sum.0, sum.1))), "{mode} {build}: {}", a.text());
            assert!(!a.text().contains("retrace:     -100"), "{mode} {build}: {}", a.text());
            // It has one function for CLIP8 and for BYTEOF, whose code is the same.
            if byte && put == "CLIP8" { continue; }
            let lines = [format!("{} is {} at ", part.0, part.1), format!("{} was computed from ", sum.0)].map(|said| a.line_said(&said));
            assert_eq!(lines, [line(put), line(sum.2)], "{mode} {build}: {}", a.text());
            assert!(!a.lines_of(CUTS).contains(&line("WIDENED")), "{mode} {build}: {}", a.text());
        }
        // The lowest bits of a sum are said to be that, and then what the sum was.
        for (mode, part, made, step, first) in [("ring", "3 is bits 0 to 2 of 11 at ", "11 was computed from 2 values at ", "computed 11 from 5, 6", "part 3"),
                                                ("ring0", "0 is bits 0 to 2 of 8 at ", "8 was computed from 2 values at ", "computed 8 from 5, 3", "part 0")] {
            let Some(a) = explained(program, mode) else { return };
            // Of constants nothing says that the word was one number, which optimised code can have others beside: there the line and what it added are said, and not the sum.
            if build == "optimised" {
                let n = first.rsplit(' ').next().unwrap();
                assert_eq!(a.line_said(&format!("{n} was computed from 2 values at ")), line("RING"), "{mode}: {}", a.text());
                assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {n} from {}", step.split(" from ").nth(1).unwrap())), "{mode}: {}", a.text());
                continue;
            }
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), (first, sorted(step)), "{mode} {build}: {}", a.text());
            assert_eq!([part, made].map(|said| a.line_said(said)), [line("RING"); 2], "{mode} {build}: {}", a.text());
        }
    }
    // An optimising compiler has one instruction that shifts and masks.
    let Some(a) = explained(retrace_guest::CUTS_O, "middle3") else { return };
    assert_eq!((sorted(&a.steps()[0]), a.line_said("5 was computed from 2 values at ")), (sorted("computed 5 from 300, 252"), line("MIDDLE3")), "{}", a.text());
}

/// What is said to be bits of a number are bits of one that the step had: an optimised build makes -720 and shifts it to its member by one product, and 253 is no part of a number of
/// the program's there, but of 4247781376. The sentence was printed, and is taken back now where the step that it names does not bear it out. 268435448 is no part of 65411.
#[test]
fn a_sentence_that_its_step_does_not_bear_out_is_not_printed() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "ones") else { return };
        assert!(!a.text().contains(" of 65411"), "{build}: {}", a.text());
        let Some((a, stderr)) = explained_with(program, "upper16", &[(util::SENTENCES, "1")]) else { return };
        assert!(!a.text().contains("4247781376"), "{build}: {}\n{stderr}", a.text());
        assert_eq!(stderr.contains(util::NOT_BORNE_OUT), build == "optimised", "{build}: {}\n{stderr}", a.text());
    }
}

/// In a debug build the constants are the program's, and all of them are listed: a divisor of 4, which the code shifts by, too; and a number that was calculated with is named
/// whole, whatever a mask left of the result. An optimised build has numbers of the compiler's, and gets the line without them.
#[test]
fn constants_are_listed_whole_or_not_at_all() {
    let line = |marker| marker_line(CUTS, marker);
    // The bits that a mask or a shift left out made the carry: 300 is what 512 was computed from, and not `1, bits 8 to 63 of 300`. A part and the whole of it are one number.
    let listed = [("share", "42", "4, 30, 41, 85, 12", "SHARE"), ("aligned", "16", "13", "ALIGNED"), ("midpoint", "18", "11, 25, 2", "MIDPOINT"), ("pages", "512", "300", "PAGES"),
                  ("carry", "1", "200, 100", "CARRY"), ("twice", "21", "13", "TWOFOLD")];
    for (mode, value, from, marker) in listed {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value} from {from}")], "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from ")), line(marker), "{mode}: {}", a.text());
    }
    // The code turns to the left by `by` as `n << (by & 31) | n >> 1 >> (31 - (by & 31))`.
    for (mode, value, marker) in [("rotated", "40", "ROTATED"), ("dotted", "167772423", "DOTTED")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value} from constants")], "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from constants in the code at ")), line(marker), "{mode}: {}", a.text());
    }
    // 225 is 250 less a tenth, which an optimised build has as a product with 3435973837. Characters are no exception.
    for (mode, value, marker) in [("share", "42", "SHARE"), ("dotted", "167772423", "DOTTED"), ("pages", "512", "PAGES"), ("carry", "1", "CARRY"), ("twice", "21", "TWOFOLD"), ("disc", "225", "DISC"),
                                  ("rest", "88", "LEFTOVER"), ("clear", "52", "CLEAR"), ("split", "42", "SPLIT"), ("mix", "')'", "MIX"), ("sumup8c", "8", "SUMUP8")] {
        let Some(a) = explained(retrace_guest::CUTS_O, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value} from constants")], "optimised {mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from constants in the code at ")), line(marker), "optimised {mode}: {}", a.text());
    }
}

/// A byte of a number in network order: it is said to be one of the number that the program has, at the line that read it, whichever way the bytes lie in memory. The turned word,
/// 1880162560, is no number of the program's, and the line that made 70000 made no 112.
#[test]
fn a_byte_of_a_number_in_network_order_is_one_of_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "network") else { return };
        assert_eq!(a.steps(), ["part 112", "computed 70000 from 70", "constant 70"], "{build}: {}", a.text());
        // The optimised build has the load at the end of the function.
        let read = marker_line(CUTS, "WIRED") + u64::from(build == "optimised");
        assert_eq!(a.line_said("112 is the low byte of 70000 at "), read, "{build}: {}", a.text());
        assert_eq!(a.line_said("70000 was computed from 70 at "), marker_line(CUTS, "KILO"), "{build}: {}", a.text());
        // The first byte, which lies at the bottom of the turned word.
        let Some(a) = explained(program, "highest") else { return };
        assert_eq!(a.steps()[0], "part 6", "{build}: {}", a.text());
        assert_eq!(a.line_said("6 is bits 24 to 31 of 112000000 at "), read, "{build}: {}", a.text());
    }
}

/// The line that made the value is said, which is the last one that changed the number it was computed from: which of the lines before it changed it first is not. A mask, a cast or
/// a shift can be that line, also where the number was the same once more on its way.
#[test]
fn the_last_line_that_changed_a_number_is_said() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "folded") else { return };
        assert_eq!(a.line_said("237 was computed from 4 at "), line("LESSONE"), "{build}: {}", a.text());
        let lines = a.lines_of_steps();
        assert_eq!((lines[0].first(), lines[0].last()), (Some(&line("TRIPLE")), Some(&line("LESSONE"))), "the JSON has all of them, {build}: {}", a.op);
    }
    // An optimising compiler can join these lines. 170 as an `i8`: the sum changed 70, and the cast made the value.
    for (mode, start, marker) in [("thrice", "72 was computed from 9 at ", "THRICE"), ("shrunk", "-86 was computed from 70 at ", "SHRUNK"), ("rounded", "33 was computed from 16 at ", "ROUND4"),
                                  ("undone", "32 was computed from 16 at ", "UNDO3"), ("shifted3", "522 was computed from 1040 at ", "SHR3"), ("cast3", "-172 was computed from 70 at ", "CAST3"),
                                  ("div3", "17 was computed from 70 at ", "DIV3"), ("sum3", "134 was computed from 20 at ", "SUM3"), ("even3", "18 was computed from ", "EVEN3"),
                                  ("roundup1", "9 was computed from 1 at ", "ROUNDUP3"), ("pages2", "512 was computed from 300 at ", "PAGES2"), ("forked3", "345 was computed from 300 at ", "FORKED3"),
                                  ("halved3", "30 was computed from ", "HALVED3"), ("halfup8", "8 was computed from ", "HALFUP2"), ("halfneg", "4294967288 was computed from -24 at ", "HALFNEG2"),
                                  ("unsigned3", "424 was computed from 205 (-51 as i8) at ", "UNSIGNED3"), ("masked3", "135 was computed from ", "MASKED3"), ("narrow3", "90 was computed from ", "NARROW3"),
                                  ("narrow64", "16 was computed from ", "NARROW643")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.line_said(start), line(marker), "{mode}: {}", a.text());
    }
    // A mask that left the number as it was is not that line, and nor is one that put it beside others in a word.
    for (mode, start) in [("roundup8", "8 was computed from 1 at "), ("roundup8r", "8 was computed from 1, the value the assert expected, at ")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.line_said(start), line("ROUNDUP8"), "{mode}: {}", a.text());
    }
    // From however many values it was computed. Of 11 the mask made it.
    for (mode, of, marker) in [("sumup8", "3, 5", "SUMUP8"), ("sumcut8", "6, 5", "SUMUP9")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps()[0], format!("computed 8 from {of}"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("8 was computed from 2 values at "), line(marker), "{mode}: {}", a.text());
    }
    // The same number in more bytes is no other one.
    let Some(a) = explained(retrace_guest::CUTS, "longer") else { return };
    assert_eq!((a.steps()[0].as_str(), a.line_said("-56 was computed from 2 values at ")), ("computed -56 from -60, 4", line("LONGER1")), "{}", a.text());
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "next8") else { return };
        assert_eq!(a.line_said("8 was computed from 7"), line("NEXT8"), "{build}: {}", a.text());
        assert!(!a.lines_of(CUTS).contains(&line("PACK8")), "{build}: {}", a.text());
    }
    // A line that only put the bytes of the value in their order again made nothing.
    let Some(a) = explained(retrace_guest::CUTS, "backward") else { return };
    assert_eq!(a.line_said("70001 was computed from 70000 at "), line("AGAIN"), "{}", a.text());
    assert!(!a.lines_of(CUTS).contains(&line("BACKWARD")), "{}", a.text());
    // The same of the lowest two bytes of a number, as a port is.
    for (build, program) in BOTH_CUTS {
        for (mode, start, marker) in [("port2", "4485 was computed from 2 values at ", "PORT2"), ("port1", "4465 was computed from ", "PORT1"), ("fragment", "4485 was computed from 2 values at ", "PORT2"),
                                        ("pair2", "4485 was computed from 2 values at ", "PORT2"), ("wirelast", "149 was computed from 2 values at ", "WIRELAST"),
                                        ("wirehigh", "3204 was computed from 2 values at ", "WIREHIGH"), ("brighter", "42 was computed from 3 values at ", "RGBWORD"),
                                        ("nexthost", "22 was computed from ", "HOSTWORD"), ("halfif", "50 was computed from 49 at ", "HALFIF1")] {
            let Some(a) = explained(program, mode) else { return };
            // The debug build cuts the port out of the sum only after that, so the sum is said there.
            let start = match (build, mode) { ("debug", "port2" | "pair2") => "70021 was computed from 2 values at ", ("debug", "port1") => "70001 was computed from 70000 at ", _ => start };
            assert_eq!(a.line_said(start), line(marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// A number that was stored in two bytes with the highest first is followed to the two stores, also through a block copy. That copies a short block byte by byte, which says nothing of how
/// the number was stored: one that was stored at once keeps the list of its bytes.
#[test]
fn bytes_that_a_block_copy_brought_were_stored_where_they_came_from() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        for mode in ["pairfar", "pairmoved"] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            for (said, marker, of) in [("last write", "PAIRLOW", ", to the low byte of the 2 bytes of the number"), ("  the high byte was last written by", "PAIRHIGH", "")] {
                let said = format!("retrace:   {said}{}cuts::put_apart at ", if marker == "PAIRLOW" { ": " } else { " " });
                assert!(text.lines().any(|l| l.starts_with(&said) && l.contains(&format!("{CUTS}:{} on thread ", line(marker))) && l.ends_with(of)), "{build} {mode}, {marker}: {text}");
            }
            assert!(!text.contains("memmove"), "{build} {mode}: {text}");
        }
        let Some(a) = explained(program, "wiremoved") else { return };
        assert_eq!(a.line_said("4485 was computed from 2 values at "), line("NET2"), "{build}: {}", a.text());
        for byte in [17, 133] { assert!(a.text().contains(&format!("retrace:     {byte} (1 bytes at ")), "{build}: {}", a.text()); }
        assert!(!a.text().contains("could not follow"), "{build}: {}", a.text());
    }
}

/// A sum can be too long for its member of a word, or for a byte with a sign. The line that put it there cut it, also where one instruction does both, `bfi`, and the sum made the longer
/// one. Where nothing was cut the sum made the value.
#[test]
fn a_sum_that_is_too_long_for_its_member_was_cut_by_the_line_that_put_it_there() {
    let (line, in_c) = (|marker| marker_line(CUTS, marker), marker_line("c/cuts_c.c", "CBITS"));
    for (build, program) in BOTH_CUTS {
        let debug = build == "debug";
        for (mode, said, at) in [("dayput", if debug { "8 is bits 0 to 4 of 456 at " } else { "8 was computed from 2 values at " }, line("DAYPUT")), ("tint", "132 is the low byte of 900 at ", line("TINT")),
                                 ("tint", "900 was computed from 300 at ", line(if debug { "TINTSUM" } else { "TINT" })), ("fits", "16 was computed from 2 values at ", line("SUM6")),
                                 ("c_bits0", "8 is bits 0 to 5 of 456 at ", in_c), ("c_bits0", "456 was computed from 2 values at ", in_c), ("c_bits2", "8 was computed from 2 values at ", in_c),
                                 ("smallb", "-56 is the low byte of 456 at ", line("SMALL")), ("smallref", "-56 is the low byte of 456 at ", line("SMALL"))] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(said), at, "{mode} {build}: {}", a.text());
            // The sign is that of the byte, which was read with one, and not of what it is the lowest byte of.
            if mode.starts_with("small") { assert!(a.text().contains("retrace:     156 ") && !a.text().contains("retrace:     -100"), "{mode} {build}: {}", a.text()); }
        }
        // Counted up in the register that has another one below it, the value lies in its upper half, which has room for 4 bytes of the 8 that go on.
        let Some(a) = explained(program, "hilong") else { return };
        let said = if debug { ("7 was computed from 6 at ", "HIUP") } else { ("7 is bits 32 to 63 of 30064771273 at ", "HILONG") };
        assert_eq!(a.line_said(said.0), line(said.1), "{build}: {}", a.text());
        // The debug build has the 456 in a register of its own.
        let Some(a) = explained(program, "dayput") else { return };
        if debug { assert_eq!(a.line_said("456 was computed from 2 values at "), line("DAYSUM"), "{}", a.text()); }
    }
}

/// A member that was made in its place in a word was made there, whatever lies above it, and what took it out made nothing. One that the word had with more bits was cut by what took it
/// out: the word was put together with the whole of it.
#[test]
fn a_member_was_made_where_it_was_put_in_a_word_but_for_one_that_was_too_long() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker) in [("monthin", 4, "PACKEDDAY"), ("monthout", 3, "MONTH"), ("monthnext", 0, "MONTH"), ("monthup", 12, "NEXTMONTH")] {
            // The debug build shifts the date down in a register before it masks it, and nothing says there whether that is one number.
            if (mode, build) == ("monthup", "debug") { continue; }
            let Some(a) = explained(program, mode) else { return };
            // The debug build has the 8 in a register, and says of which bits of it the 0 is.
            let said = format!("{value} {} ", if a.text().contains("0 is bits 0 to 2 of 8 at ") { "is bits 0 to 2 of 8" } else { "was computed from" });
            assert_eq!(a.line_said(&said), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// A number just below a power of two has ones above its low byte in a member of a word: 1000 in 10 bits, 4000 in 12, and 500 below a 0. They are no copies of a sign: the byte was
/// said to be computed where the 1000 was made, or on the line that packed it.
#[test]
fn a_byte_of_a_number_that_fills_its_member_is_cut_and_has_no_sign() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        for (mode, part, of, by, packed) in [("size10", 232, 1000, 8, "SIZE10"), ("size12", 160, 4000, 32, "SIZE12"), ("size9", 244, 500, 4, "SIZE9")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), (format!("part {part}").as_str(), sorted(&format!("computed {of} from 125, {by}"))), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{of} was computed from 2 values at ")), line("TIMED"), "{mode} {build}: {}", a.text());
            assert!(!a.lines_of(CUTS).contains(&line(packed)), "{mode} {build}: {}", a.text());
            // The optimised build has one function for all that take the low byte.
            if build == "debug" { assert_eq!(a.line_said(&format!("{part} is the low byte of {of} at ")), line("SIZELOW"), "{mode}: {}", a.text()); }
        }
        // A byte that is below 0 is all of the number.
        let Some(a) = explained(program, "smallneg") else { return };
        assert_eq!(a.line_said("-24 was computed from 2 values at "), line("SMALL"), "{build}: {}", a.text());
        // Where the debug info has no type for the operand, both numbers that the byte can be are said.
        assert!([["-20 ", "236 (-20 as i8) "], ["-4 ", "252 (-4 as i8) "]].iter().all(|n| n.iter().any(|n| a.text().contains(&format!("retrace:     {n}")))), "{build}: {}", a.text());
        assert!(!a.text().contains("low byte of"), "{build}: {}", a.text());
    }
}

/// Optimised code multiplies all of a word for `s->id *= 3` and puts back the bits of the member: 3698103172, three times the word, was said to be the program's.
#[test]
fn a_member_that_was_multiplied_in_its_word_was_computed_from_the_member() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, program) in [("c_triple0", retrace_guest::CUTS), ("c_triple2", retrace_guest::CUTS)] {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!(a.line_said("900 was computed from 300, bits 0 to 11 of 4096012588, at "), line("CTRIPLE"), "{mode}: {}", a.text());
        assert!(!a.text().contains("3698103172"), "{mode}: {}", a.text());
    }
}

/// A byte that is written once more after it was read, the same one, is no part of the number, and neither is a zero that a system call wrote where one was. The line that put the bytes
/// together is the answer there: the store that came after, or the line that zeroed the buffer, was named.
#[test]
fn only_a_store_that_the_number_was_read_from_is_named_for_its_byte() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        for (mode, said, marker, not) in [("readtwice", "4485 was computed from 2 values at ", "READTWICE", "PUTOTHER"), ("readtaken", "200 was computed from 2 values at ", "READANDTAKE", "TAKEHIGH"),
                                          ("pieces13", "70300 was computed from 4 values at ", "NET4", "ZEROED"), ("pieces1111", "70300 was computed from 4 values at ", "NET4", "ZEROED")] {
            let Some(a) = explained(program, mode) else { return };
            // An optimised build can have the end of the function for the step that puts them together.
            let (at, end) = (a.line_said(said), u64::from(build != "debug" && marker != "NET4"));
            assert!((line(marker)..=line(marker) + end).contains(&at), "{mode} {build}: {}", a.text());
            assert!(!a.lines_of(CUTS).contains(&line(not)) && !a.text().contains("byte was last written by"), "{mode} {build}: {}", a.text());
        }
    }
}

/// `(a + b) & 0x1fff`: the mask cut the sum, and the sum's line made the longer number. So it does where the number was turned on the way: the value got the line of the sum there.
#[test]
fn a_mask_of_a_sum_made_the_value_and_the_sum_what_was_masked() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "flagged") else { return };
        assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part 4485", sorted("computed 20869 from 20848, 21")), "{build}: {}", a.text());
        assert_eq!([a.line_said("4485 is bits 0 to 12 of 20869 at "), a.line_said("20869 was computed from 2 values at ")], [line("WITHOUTFLAGS"), line("FLAGGED")], "{build}: {}", a.text());
        // `parse` makes a number of one digit by no product at all, and a u16 of five by a loop of shifts and sums, of which nothing says in optimised code that it is one number.
        for (mode, part, sum) in [("flagged16", 4485, 20_869), ("flaggedfour", 1677, 9869), ("flaggedone", 4471, 20_855)] {
            let Some(a) = explained(program, mode) else { return };
            if (mode, build) == ("flagged16", "optimised") { assert_eq!(a.line_said("4485 was computed from 2 values at "), line("WITHOUTFLAGS"), "{mode} {build}: {}", a.text()); continue; }
            assert_eq!([a.line_said(&format!("{part} is bits 0 to 12 of {sum} at ")), a.line_said(&format!("{sum} was computed from 2 values at "))], [line("WITHOUTFLAGS"), line("FLAGGED")], "{mode} {build}: {}", a.text());
        }
        // Of two constants nothing says that they are no words with several members, of which optimised code calculates with all. The line of the mask is right there too.
        let Some(a) = explained(program, "flaggedk") else { return };
        let (said, marker) = if build == "debug" { ("20869 was computed from 2 values at ", "FLAGGED") } else { ("4485 was computed from 2 values at ", "WITHOUTFLAGS") };
        assert_eq!(a.line_said(said), line(marker), "{build}: {}", a.text());
        for (mode, value, marker) in [("wire13", 6293, "WIRE13"), ("wire11", 149, "WIRE11")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.text().contains(&format!("retrace:   {value} is bits 0 to ")) && a.lines_of(CUTS).contains(&line(marker)), "{mode} {build}: {}", a.text());
            // The number that was sent is only followed to its sum in the debug build.
            let of_all = "210000021 was computed from 2 values at ";
            if a.text().contains(of_all) { assert_eq!(a.line_said(of_all), line("PRODUCT4"), "{mode} {build}: {}", a.text()); continue; }
            assert_eq!(a.line_said(&format!("{value} was computed from 2 values at ")), line(marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// The same of a member that lies above others, whose product optimised code makes of the word shifted down, and of one that is only read: the sum of the word was said to be the program's,
/// 4096012589 for 301.
#[test]
fn a_number_that_was_calculated_in_a_word_is_the_member_alone() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, said, marker) in [("c_after0", "301 was computed from 300, bits 0 to 11 of 4096012588, at ", "CAFTER"), ("c_after2", "301 was computed from 300, bits 0 to 11 of 4096012588, at ", "CAFTER"),
                                 ("c_triplec0", "900 was computed from 300, bits 11 to 19 of 1294557479, at ", "CTRIPLEC"), ("c_triplec2", "388 was computed from 300, bits 11 to 19 of 1294557479, at ", "CTRIPLEC")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.line_said(said), line(marker), "{mode}: {}", a.text());
        assert!(!a.text().contains("4096012589"), "{mode}: {}", a.text());
    }
}

/// What cleared the bits above a struct in its register took nothing out of its members: `and x0, x0, #0xffffffffffff` before a call was said to have taken the upper byte.
#[test]
fn a_mask_above_a_struct_took_no_byte_of_a_member() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for mode in ["c_passes0", "c_passes2"] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!([a.line_said("35 is bits 8 to 31 of 9029 at "), a.line_said("9029 was computed from 2 values at ")], [line("CUPPER"), line("CWITH")], "{mode}: {}", a.text());
        assert!(!a.lines_of("c/cuts_c.c").contains(&line("CPASSES")), "{mode}: {}", a.text());
    }
}

/// The step that took a part out is one that the part came by. Another line can have read the same bits before it, for another number.
#[test]
fn a_line_that_the_value_did_not_come_by_did_not_take_it_out() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for mode in ["c_passboth0", "c_passboth2"] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!([a.line_said("35 is bits 8 to 31 of 9029 at "), a.line_said("9029 was computed from 2 values at ")], [line("CTAKE"), line("CWITH")], "{mode}: {}", a.text());
        for never in ["CREST", "CPASSBOTH"] { assert!(!a.lines_of("c/cuts_c.c").contains(&line(never)), "{mode}: {never}: {}", a.text()); }
    }
    // The cast is no packing, though the bit above its 44 is a 0 in 1068 and a 1 in the word. One instruction does both where the code is optimised.
    let Some(a) = explained(retrace_guest::CUTS, "packkind") else { return };
    let cut = a.line_said("44 is the low byte of 1068 at ");
    assert!(["PACKCUT", "PACKWIDE"].map(|m| marker_line(CUTS, m)).contains(&cut), "{cut}: {}", a.text());
}

/// A member that begins above another one is multiplied with all that lies above it, and one of 24 bits, which no type has, is counted up in its word: no number is said that only the register had.
#[test]
fn a_calculation_with_a_member_in_its_word_is_said_of_the_member() {
    for (mode, n, by, marker) in [("c_midtimes", "1904", "300", "CMIDTIMES"), ("c_midread", "1904", "300", "CMIDREAD"), ("c_next24", "301", "300", "CNEXT24")] {
        for built in ["0", "2"] {
            let Some(a) = explained(retrace_guest::CUTS, &format!("{mode}{built}")) else { return };
            let text = a.text();
            for never in ["5054764", "101095280", "1579820", "1295768464", "117440813"] { assert!(!text.contains(never), "{mode}{built}: {never}: {text}"); }
            assert!(text.contains(&format!("retrace:   {n} ")) && text.contains(&format!(" {by}")), "{mode}{built}: {text}");
            assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", marker)), "{mode}{built}: {text}");
        }
    }
}

/// The sum of two members of a word goes back into the one that lay in that place, and not into the wider one. That one was a number of its own, and with it 1295768464 would be taken
/// for the sum, which only the register had. This holds the answer. That the place decides, and not the width, is held by the unit test of `goes_back`: with the wider one this stays green.
#[test]
fn a_sum_of_two_members_goes_back_into_the_place_of_one() {
    for (_, program) in BOTH_CUTS {
        for mode in ["c_widesum0", "c_widesum2"] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            assert_eq!(a.line_said("144 was computed from 2 values at "), marker_line("c/cuts_c.c", "CWIDESUM"), "{mode}: {text}");
            for (of, part) in [("60", "bits 12 to 19"), ("100", "the low byte")] {
                assert!(text.lines().any(|l| l.starts_with(&format!("retrace:     {of} (")) && l.ends_with(&format!("), {part} of 1294188644"))), "{mode}: {of}: {text}");
            }
            for never in ["1579820", "1295768464"] { assert!(!text.contains(never), "{mode}: {never}: {text}"); }
        }
    }
}

/// The upper half of a number that was made longer with its sign was made of the last bit of the shorter one, but not by what stored or made that one.
#[test]
fn the_upper_half_of_a_widened_number_was_not_made_where_the_shorter_one_was_stored() {
    for (build, program) in BOTH_CUTS {
        for (mode, value) in [("seekpos", "0"), ("seekneg", "4294967295"), ("seekposfar", "0"), ("seeknegfar", "4294967295")] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            // What is said of it is said of the line that made the number longer or of the one that read the half, and of no other.
            let lines: Vec<u64> = text.lines().filter(|l| l.starts_with(&format!("retrace:   {value} ")) && l.contains(" at ")).filter_map(|l| l.trim_end_matches(':').rsplit(':').next()?.parse().ok()).collect();
            assert!(lines.iter().all(|l| ["SEEKWIDEN", "SEEKSPLIT"].map(|m| marker_line(CUTS, m)).contains(l)), "{mode} {build}: {lines:?}: {text}");
            let made_in = |f: &str| text.lines().any(|l| [value, "1"].iter().any(|v| l.starts_with(&format!("retrace:   {v} "))) && l.ends_with(&format!(" in cuts::{f}")));
            assert!(!["seek_keep", "seek_make"].into_iter().any(made_in), "{mode} {build}: {text}");
            // Where nothing else had been loaded with it, the line that took the half says what it is of. The optimised build has that line from the function that called it.
            let whole = match mode { "seekposfar" => "28", "seeknegfar" => "18446744073709551604 (-12 as i64)", _ => continue };
            let place = if build == "debug" { format!("cuts.rs:{}", marker_line(CUTS, "SEEKSPLIT")) } else { "cuts::seek_split".into() };
            assert!(text.lines().any(|l| l.starts_with(&format!("retrace:   {value} is bits 32 to 63 of {whole} ")) && l.ends_with(&place)), "{mode} {build}: {text}");
        }
    }
}

/// Some bits of a number that were taken out after a system call, and of it after another one: the line that made the number made all of it, and is not said to have made those bits.
#[test]
fn the_line_that_made_a_number_is_not_said_to_have_made_the_bits_that_a_later_one_took() {
    for (build, program) in BOTH_CUTS {
        for (mode, part, of, from) in [("putfour", "12 is bits 0 to 3 of 2748", "2748", "229"), ("puteight", "188 is the low byte of 2748", "2748", "229")] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            assert!(text.lines().any(|l| l == format!("retrace:   {part}")), "{mode} {build}: {text}");
            // Code that isn't optimised names the factor 12 only where it was loaded.
            assert_eq!(a.line_said(&format!("{of} was computed from ")), marker_line(CUTS, "TIMES12"), "{mode} {build}: {text}");
            assert!(text.lines().any(|l| l.starts_with(&format!("retrace:   {of} was computed from {from} at ")) || l.starts_with(&format!("retrace:     {from} "))), "{mode} {build}: {text}");
            assert!(!text.contains(&format!("retrace:   {} was computed", part.split(' ').next().unwrap())), "{mode} {build}: {text}");
        }
        // Where nothing says that the product is one number, nothing is said of what made the bits.
        let Some(a) = explained(program, "putfourk") else { return };
        assert!(!a.text().contains("retrace:   12 was computed"), "{build}: {}", a.text());
    }
}

/// Ones above a byte are its sign only where the number that was made of it has one: 250 is no -6, though the three bytes above it in the register are 255.
#[test]
fn a_byte_with_ones_beside_it_is_not_below_zero() {
    for (build, program) in BOTH_CUTS {
        for (mode, n, marker) in [("darker", 240, "DARKER"), ("less300", -50, "LESS300")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps()[0], format!("computed {n} from 250"), "{mode} {build}: {}", a.text());
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode} {build}: {}", a.text());
        }
    }
}

/// `(ntohs(x) & 0x1fff) * 8` is one shift and one mask of a word that was turned round. What the shift leaves above the two bytes is the compiler's: 67016, eight times the 8377 with its
/// flag, was said to be the program's.
#[test]
fn a_shift_out_of_a_turned_word_by_no_whole_bytes_makes_no_number_of_the_programs() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "eighths") else { return };
        assert!(!a.text().contains("67016"), "{build}: {}", a.text());
        assert_eq!(a.line_said("1480 was computed from 8377, put together of 2 places in memory, at "), marker_line(CUTS, "EIGHTHS"), "{build}: {}", a.text());
    }
}

/// What turned a number back to its own order made nothing, also where fewer of its bytes are followed than it has.
#[test]
fn the_lower_half_of_a_number_that_was_turned_back_was_made_by_its_sum() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "wirelow") else { return };
        assert!(a.text().contains("retrace:   22677 is the low 2 bytes of 210000021 at "), "{build}: {}", a.text());
        let said = if a.text().contains("retrace:   210000021 was computed from ") { "210000021 was computed from 2 values at " } else { "22677 was computed from 2 values at " };
        assert_eq!(a.line_said(said), marker_line(CUTS, "PRODUCT4"), "{build}: {}", a.text());
        assert!(!a.lines_of(CUTS).contains(&marker_line(CUTS, "WIRELOW")), "{build}: {}", a.text());
    }
}

/// A mask in a register that clears nothing left the number as it was, and the line of the sum made it. Where it clears something, the line of the mask did.
#[test]
fn a_mask_that_cleared_nothing_made_no_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker) in [("flagsoff", 11, "FLAGSUM"), ("flagscut", 3, "FLAGSOFF"), ("alignto", 64, "ALIGNSUM"), ("aligncut", 64, "ALIGNTO"),
                                      ("lowbits", 11, "LOWSUM"), ("lowcut", 3, "LOWBITS")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(&format!("{value} ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// A sum that shifts what it adds to the place of a member made that member, `state + (n << 8)`, and not the line that takes it out.
#[test]
fn a_member_was_made_by_the_sum_that_shifted_a_number_to_its_place() {
    for (build, program) in BOTH_CUTS {
        for (mode, part, word, marker) in [("addto", 11, 2819, "ADDTO"), ("addto2", 11, 2819, "ADDTO"), ("orto", 7, 1795, "ORTO"), ("xorto", 3, 771, "XORTO"),
                                          ("addthree", 25, 6403, "ADDTHREE"), ("addten", 74, 18_947, "ADDTEN")] {
            let Some(a) = explained(program, mode) else { return };
            // Code that isn't optimised keeps the product on the stack before it adds it, and nothing says there that its lowest byte is 0.
            if matches!(mode, "addthree" | "addten") && build == "debug" { assert_eq!(a.line_said(&format!("{part} was computed from 2 values at ")), marker_line(CUTS, "READERS"), "{mode}: {}", a.text()); continue; }
            assert_eq!(a.line_said(&format!("{word} was computed from 2 values at ")), marker_line(CUTS, marker), "{build} {mode}: {}", a.text());
            for of in ["7 (", "1027 ("] { assert!(a.text().contains(&format!("retrace:     {of}")), "{build} {mode}: {of}: {}", a.text()); }
            assert!(!a.text().contains(&format!("retrace:   {part} was computed")), "{build} {mode}: {}", a.text());
        }
        // Of two constants nothing says whether the word is one number. The sum made what lies in that place all the same, of what each of them has there.
        for (mode, part, marker) in [("addtok", 11, "ADDTO"), ("ortok", 7, "ORTO")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(&format!("{part} was computed from 2 values at ")), marker_line(CUTS, marker), "{build} {mode}: {}", a.text());
            for of in ["7 (", "4 ("] { assert!(a.text().contains(&format!("retrace:     {of}")), "{build} {mode}: {of}: {}", a.text()); }
            assert!(!a.text().contains("could not follow it further"), "{build} {mode}: {}", a.text());
        }
        // The same of a product. Its register was asked about again and again, as each answer led back to it: `explain` did not end, and `explained` stops it then.
        let Some(a) = explained(program, "addthreek") else { return };
        let marker = if build == "optimised" { "ADDTHREE" } else { "READERS" };
        assert_eq!(a.line_said("25 was computed from 2 values at "), marker_line(CUTS, marker), "{build}: {}", a.text());
        assert_eq!(a.text().matches("25 is bits ").count(), usize::from(build == "optimised"), "{build}: {}", a.text());
    }
}

/// What a number was put beside in a word has no part in it: 17 and 4 made the 5 that another number, 18, lies below, and that is read back out of the upper half of a byte.
#[test]
fn a_number_is_not_made_of_what_it_was_put_beside() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "brighter") else { return };
        assert_eq!(a.steps()[0], "computed 42 from 0, 0, 21", "{build}: {}", a.text());
        assert!(!a.text().contains("4279566336"), "the members of a struct as one number: {build}: {}", a.text());
        for (mode, said) in [("topwords", "topwords"), ("quadwords", "20 was computed from 5, bits 4 to 7 of 80, at ")] {
            let Some(a) = explained(program, mode) else { return };
            if mode == "quadwords" { assert_eq!(a.line_said(said), marker_line(CUTS, "QUADWORDS"), "{build}: {}", a.text()); }
            assert_eq!(sorted(a.steps().iter().find(|s| s.starts_with("computed 5 ")).unwrap()), sorted("computed 5 from 17, 4"), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said("5 was computed from 2 values at "), marker_line(CUTS, "WORDS4"), "{mode} {build}: {}", a.text());
        }
    }
}

/// One instruction of an optimised build stands for the same sum in two branches, and has no line. The one before it made another number.
#[test]
fn a_step_without_a_line_has_not_that_of_the_step_before() {
    let line = |marker| marker_line(CUTS, marker);
    let Some(a) = explained(retrace_guest::CUTS_O, "netprice") else { return };
    assert!(a.text.iter().any(|l| l.starts_with("retrace:   140 was computed from 49") && l.ends_with(" in cuts::net_price")), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS, "netprice") else { return };
    assert_eq!(a.line_said("140 was computed from 49 at "), line("NETSHORT"), "{}", a.text());
}

/// A mask that left out a bit of the month made the value, and not the line that had put the month in the date.
#[test]
fn a_value_was_made_on_the_line_that_cut_it() {
    let Some(a) = explained(retrace_guest::CUTS, "month") else { return };
    assert_eq!(a.line_said("3 was computed from "), marker_line(CUTS, "MONTH"), "{}", a.text());
    // Of a month of 8 it leaves 0.
    let Some(a) = explained(retrace_guest::CUTS, "month8") else { return };
    assert_eq!(a.line_said("0 was computed from "), marker_line(CUTS, "MONTH"), "{}", a.text());
    // A count that lies above another member was made by the line that counted it up there, and the one that takes it out makes nothing.
    let Some(a) = explained(retrace_guest::CUTS, "locked") else { return };
    assert_eq!(a.line_said("5 was computed from 4, bits 8 to 15 of 1027, at "), marker_line(CUTS, "LOCKREAD"), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS_O, "locked") else { return };
    assert_eq!((a.line_said("5 is bits 8 to 31 of 1283 at "), a.line_said("1283 was computed from 1027 at ")), (marker_line(CUTS, "LOCKED"), marker_line(CUTS, "LOCKREAD")), "{}", a.text());
    // Its word is one number, and the 4 is some bits of that: it was not calculated where the text was parsed.
    for (build, program, mode, counted) in [("debug", retrace_guest::CUTS, "locked", "LOCKREAD"), ("optimised", retrace_guest::CUTS_O, "locked", "LOCKREAD"),
                                            ("debug", retrace_guest::CUTS, "recount", "ADDREAD"), ("optimised", retrace_guest::CUTS_O, "recount", "ADDREAD")] {
        let Some(a) = explained(program, mode) else { return };
        let said = if a.text().contains("retrace:   5 was computed from ") { "5 was computed from 4, bits 8 to 15 of 1027, at " } else { "1283 was computed from 1027 at " };
        assert_eq!(a.line_said(said), marker_line(CUTS, counted), "{mode} {build}: {}", a.text());
        assert!(a.text().contains("retrace:   parsed from the text \"1027\" ") && !a.text().contains("retrace:   4 was computed"), "{mode} {build}: {}", a.text());
    }
}

/// A number is shown with the sign and the bits that the program has: 205 of a byte that is divided as an `i32`, -30 of which a cast keeps the lowest two bytes, and 3000000000
/// that a product of two signed numbers is added to.
#[test]
fn an_operand_has_the_sign_and_the_bits_that_the_program_has() {
    for (mode, value, from, marker) in [("tenths8", "20", "205, 10", "TENTHS8"), ("percent8", "78", "200, 100, 255", "PERCENT8"), ("tenths16", "6523", "65236, 10", "TENTHS16"),
                                        ("angle16", "330", "4294967266", "ANGLE16"), ("wrapped8", "205", "4294967245", "WRAPPED8")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        // Nothing says that a number of 4 bytes has a sign, and it is shown with both.
        if let Some(signed) = [("angle16", "4294967266 (-30 as i32)"), ("wrapped8", "4294967245 (-51 as i32)")].iter().find(|(m, _)| *m == mode) { assert!(a.text().contains(signed.1), "{mode}: {}", a.text()); }
        assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {value} from {from}")), "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from ")), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
    for (build, program) in BOTH_CUTS {
        for (mode, value) in [("strides", "2999999979"), ("strides2", "3000000021")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {value} from 3000000000, -7, 3")), "{mode} {build}: {}", a.text());
        }
        // From memory, the number that the bytes are of is named where they were used and where the code has it.
        let Some(a) = explained(program, "angle16m") else { return };
        let named = "65506, the low 2 bytes of 4294967266 (-30 as i32)";
        assert!(a.text().contains(&format!("330 was computed from {named}")), "{build}: {}", a.text());
        assert!(a.text().contains(&format!("{}, a constant in the code of cuts::main", named.replacen(',', " is", 1))), "{build}: {}", a.text());
    }
}

/// Two numbers that one load read are two, also where a line turned one of them and so used it in two pieces.
#[test]
fn two_numbers_that_one_load_read_are_two() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "turn2") else { return };
        assert_eq!(sorted(&a.steps()[0]), sorted("computed 167 from 5, 7"), "{build}: {}", a.text());
        assert_eq!(a.line_said("167 was computed from 2 values at "), marker_line(CUTS, "TURN2"), "{build}: {}", a.text());
        assert!(!a.text().contains("30064771077"), "the two of them as one number of 8 bytes: {build}: {}", a.text());
        // One number that was turned by hand is one, though its lowest bits and the others fill fewer bytes than it has.
        for (mode, value, from, marker) in [("turn17", "585105410", "70000", "TURN17"), ("turn33", "6056184812580896770", "5000000000", "TURN33")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps()[0], format!("computed {value} from {from}"), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{value} was computed from ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// A swap by shifts, as `htons` of C has it in a header of the SDK, leaves the number's low byte above it a second time. The four bytes that it made are no number of the program's,
/// and the header's line is not one of its lines.
#[test]
fn a_port_that_c_put_in_network_order_was_made_by_its_sum() {
    for (build, program) in BOTH_CUTS {
        for (mode, start, marker) in [("c_next", "8080 was computed from 8079 at ", "CNEXT"), ("c_plus", "8100 was computed from 2 values at ", "CPLUS"), ("c_size", "4485 was computed from 2 values at ", "CSIZE"),
                                        ("c_raw", "42015 was computed from 2 values at ", "CFILL")] {
            for mode in [format!("{mode}0"), format!("{mode}2")] {
                let Some(a) = explained(program, &mode) else { return };
                assert_eq!(a.line_said(start), marker_line("c/cuts_c.c", marker), "{mode} {build}: {}", a.text());
                assert!(!a.text().contains("OSByteOrder.h"), "{mode} {build}: {}", a.text());
            }
        }
    }
}

/// The members of a bitfield are numbers of their own, also where one load read all of them and only an exclusive or put them together: nobody had 2868165.
#[test]
fn the_members_of_a_bitfield_are_not_one_number() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "mixed3") else { return };
        assert_eq!(sorted(&a.steps()[0]), sorted("computed 645 from 5, 60, 700"), "{build}: {}", a.text());
        assert_eq!(a.line_said("645 was computed from 3 values at "), marker_line(CUTS, "MIXED3"), "{build}: {}", a.text());
    }
}

/// Of 300 less 212, which the code has in an array, both numbers are shown whole, though one byte holds the 88 and lldb gives it no type here.
#[test]
fn numbers_of_an_array_in_the_code_are_shown_whole() {
    for (mode, all, marker) in [("apart2", "300, 212", "APART2"), ("apart4", "400, 100, 212", "APART4")] {
        for (build, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps(), steps_in(build, [&format!("computed 88 from [{all}]")]), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said("88 was computed from "), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// The words of a step, in an order that doesn't go by which instruction ran first.
fn sorted(step: &str) -> Vec<String> {
    let mut words: Vec<String> = step.split([' ', ',']).filter(|w| !w.is_empty()).map(str::to_string).collect();
    words.sort_unstable();
    words
}

/// Of a number that was made of constants alone, the second operand of each step is as much of the answer as the first: 512 in `600 - 512`, whose low byte is that of 600, and the
/// 4 in `168 / 4`.
#[test]
fn a_number_in_a_register_is_not_left_out() {
    let line = |marker| marker_line(CUTS, marker);
    for (mode, value, all, marker) in [("rest", "88", vec!["100", "200", "300", "512"], "LEFTOVER"), ("clear", "52", vec!["100", "18446744073709547519", "4000", "48"], "CLEAR"), ("split", "42", vec!["12", "30", "4", "41", "85"], "SPLIT")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        let steps = a.steps();
        let mut from: Vec<&str> = steps[0].strip_prefix(&format!("computed {value} from ")).unwrap_or_else(|| panic!("{mode}: {}", a.text())).split(", ").collect();
        from.sort_unstable();
        assert_eq!((from, steps.len()), (all, 1), "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from ")), line(marker), "{mode}: {}", a.text());
    }
}

#[test]
#[ignore = "of a character that was made of numbers in the code alone, `explain` says that branches decided it, and in `rot` none ran"]
fn a_character_that_no_branch_decided_is_not_said_to_be_decided_by_one() {
    let Some(a) = explained(retrace_guest::CUTS_O, "rot") else { return };
    assert_eq!(a.steps(), ["computed 'O' from constants"], "{}", a.text());
    assert_eq!(a.line_said("'O' was computed from constants in the code at "), marker_line(CUTS, "ROT"), "{}", a.text());
}

/// The number that the assert expected was there, and a line made another one of it: by a division, by a shift, which is a division by 4 that the compiler knows, and by a cast.
/// That line is the answer, whether a step or a load had the number, and the chase ends.
#[test]
fn the_line_that_made_another_number_of_the_expected_one_is_the_answer() {
    for (mode, value, right, marker) in [("splitx", "42", "168", "SPLIT"), ("quarter", "42", "168", "QUARTER"), ("quarterm", "42", "168", "QUARTER"), ("lastone", "168", "1192", "LASTCALL")] {
        for (build, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.steps(), [format!("computed {value} from {right}")], "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{value} was computed from {right}, the value the assert expected, at ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
            assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["expected"], true, "{mode} {build}: {}", a.op);
        }
    }
}

/// A number of two bytes whose last byte is kept: after that is said, the number is followed, and not its last byte. The sum that made it left the byte above that as it was, as
/// one of a shorter number does.
#[test]
fn a_number_is_followed_after_its_low_byte_was_kept() {
    for (mode, made) in [("lowest", "AGAIN"), ("lowest2", "AGAIN2")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps()[..2], ["part 201", "computed 457 from 456"], "{mode}: {}", a.text());
        assert_eq!(a.line_said("201 is the low byte of 457 at "), marker_line(CUTS, "LOWEST"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("457 was computed from 456 at "), marker_line(CUTS, made), "{mode}: {}", a.text());
    }
    // Where the 300 comes from says that it is one number, in an optimised build too. Nobody had a -100.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "byteof") else { return };
        assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part -56", sorted("computed 456 from 300, 156")), "{build}: {}", a.text());
        assert_eq!([a.line_said("-56 is the low byte of 456 at "), a.line_said("456 was computed from 2 values at ")], [marker_line(CUTS, "BYTEOF"); 2], "{build}: {}", a.text());
        // The same in C, which looks for no overflow.
        for mode in ["c_byte0", "c_byte2"] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part -56", sorted("computed 456 from 300, 156")), "{mode} {build}: {}", a.text());
            assert_eq!([a.line_said("-56 is the low byte of 456 at "), a.line_said("456 was computed from 2 values at ")], [marker_line("c/cuts_c.c", "CBYTE"); 2], "{mode} {build}: {}", a.text());
        }
    }
}

/// An entry of a table is that also where an instruction then cleared some of its bits, and what chose it is followed on.
#[test]
fn an_entry_that_lost_bits_is_one_of_its_table() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker) in [("slot", "16", "SLOT"), ("masked8", "8", "MASKED8")] {
            let Some(a) = explained(program, mode) else { return };
            let said = format!("retrace:   {value} was computed from 13, an entry of a table in the code of cuts::{}, chosen by 1 (8 bytes at ", mode);
            assert_eq!(a.text.iter().filter(|l| l.starts_with(&said) && l.ends_with(&format!("{CUTS}:{}", marker_line(CUTS, marker)))).count(), 1, "{mode} {build}: {}", a.text());
            assert_eq!(a.steps(), [format!("computed {value} from 13"), "constant 1".into()], "{mode} {build}: {}", a.text());
        }
    }
}

/// A calculation that left the number as it was did not make it, also where it asks for all 8 bytes of a number of which 4 go on: `(n % 1000) as u32` of 12. With a number of the program's
/// that left it so, as a 0 that is added, the line is the one where they were used together: that number can be the fault.
#[test]
fn a_number_that_a_calculation_left_as_it_was_is_that_of_the_line_that_made_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, of, marker) in [("down64", "12", &["11", "1"][..], "NEXT64"), ("rest64", "12", &["11", "1"], "NEXT64"), ("rest500", "12", &["11", "1"], "NEXT64"), ("below64", "-12", &["-11", "1"], "NEXTBELOW"),
                                          ("once64", "12", &["11", "1", "1"], "ONCE64"), ("plus64", "12", &["11", "1", "0"], "PLUS64"), ("times64", "12", &["11", "1", "1"], "TIMES64"),
                                          ("or64", "12", &["11", "1", "0"], "OR64"), ("shift64", "12", &["11", "1", "0"], "SHIFT64")] {
            let Some(a) = explained(program, mode) else { return };
            // An input of 8 bytes, of whose type nothing is known there, is shown without its sign.
            let of: Vec<&str> = of.iter().map(|n| if build == "optimised" && *n == "-11" { "18446744073709551605" } else { n }).collect();
            assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {value} from {}", of.join(", "))), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{value} was computed from {} values at ", of.len())), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

/// The line that is said to have computed the number is not one that put it beside a 0, nor one that only made the member above it a 0. And 24 less 12 made a 12, though it had one already.
#[test]
fn a_member_with_a_0_above_it_was_not_made_by_the_line_that_put_it_there() {
    for (build, program) in BOTH_CUTS {
        for (mode, others) in [("withup0", &["TWOIN64"][..]), ("lessup", &["TWOIN64", "LESSUP"]), ("withup8", &["TWOIN64"]), ("lessup8", &["TWOIN64", "LESSUP"]), ("less64", &["NEXT64"])] {
            let Some(a) = explained(program, mode) else { return };
            let of = |l: &&String| l.starts_with("retrace:   12 was computed from ") || l.starts_with("retrace:   12 is ");
            for l in a.text.iter().filter(of) { for other in others { assert!(!l.trim_end_matches(':').ends_with(&format!("{CUTS}:{}", marker_line(CUTS, other))), "{mode} {build}: {}", a.text()); } }
            assert_eq!(a.text.iter().filter(of).count(), 1, "{mode} {build}: {}", a.text());
        }
    }
}
