//! M67: `explain` on a value that shares a register or a word with others, or that the code has at an address. The programs are the modes of
//! `retrace-guest/rs/fields.rs`, in both builds, with two parts in C.
//!
//! Each row pins all of the answer that follows the copies: `origin.steps`, and every line of a source file that the text names.
mod util;

use serde_json::Value;

/// What `explain` says of the failing assert of a mode: the text from the line that says what `left` is, and the operand of the JSON.
struct Answer { text: Vec<String>, op: Value }

/// `None`, with a line that says so, without an lldb, which `explain` asks for the operand's type.
fn explained(program: &str, mode: &str) -> Option<Answer> {
    let lldb = std::process::Command::new("/usr/bin/lldb").arg("--version").stdin(std::process::Stdio::null()).output();
    if !lldb.is_ok_and(|o| o.status.success() && o.stdout.starts_with(b"lldb-")) {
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
            format!("{} {}{}", s["kind"].as_str().unwrap(), s["value"].as_str().unwrap(), if from.is_empty() { String::new() } else { format!(" from {}", from.join(", ")) })
        }).collect()
    }

    /// The lines of `file` that the text names, in its order, but for `ask:`.
    fn lines_of(&self, file: &str) -> Vec<u64> {
        let named = format!("{file}:");
        self.text.iter().filter(|l| !l.starts_with("retrace:   ask: ")).flat_map(|l| l.split(named.as_str()).skip(1))
            .map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect()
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
