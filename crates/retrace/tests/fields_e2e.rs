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
fn explained(program: &str, mode: &str) -> Option<Answer> { explained_of(program, &[mode]) }

/// The same with the lines of instructions as they were said, `near` in optimised code and `at` in other.
fn as_said(program: &str, mode: &str) -> Option<Answer> { said_with(program, &[mode], &[]).map(|(a, _)| a) }

/// The same with `near` read as `at`, and with what optimised code loaded in the words that say it: `the 4 bytes at 0x16fdfd0c (300 as one number)`.
fn with_memory(program: &str, mode: &str) -> Option<Answer> { as_said(program, mode).map(|a| Answer { text: util::near_as_at(a.text), ..a }) }

/// The answer with its lines as the rows that both builds share read them (`util::read_as_at`), and its JSON without what says the same.
fn read(mut a: Answer) -> Answer {
    a.text = util::read_as_at(a.text);
    util::without_as_one_number(&mut a.op);
    a
}

/// The same with more arguments than the mode.
fn explained_of(program: &str, args: &[&str]) -> Option<Answer> { explained_with(program, args, &[]).map(|(a, _)| a) }

/// The same with `env` for the debugger, and what that wrote to stderr.
fn explained_with(program: &str, args: &[&str], env: &[(&str, &str)]) -> Option<(Answer, String)> { said_with(program, args, env).map(|(a, stderr)| (read(a), stderr)) }

/// The same with the lines as they were said.
fn said_with(program: &str, args: &[&str], env: &[(&str, &str)]) -> Option<(Answer, String)> {
    let mode = args[0];
    if !lldb_runs() {
        util::announce(&format!("SKIPPED fields {mode}: lldb did not run. This gate did NOT run."));
        return None;
    }
    let (run, trace) = util::record_dynamic_args(program, args);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let answer = answered(program, &trace, env);
    std::fs::remove_file(&trace).unwrap();
    Some(answer)
}

/// What `explain` says of a recording, where there is an lldb.
fn asked(program: &str, trace: &std::path::Path, env: &[(&str, &str)]) -> Option<Answer> { lldb_runs().then(|| read(answered(program, trace, env).0)) }

/// The lines as they were said. Of an optimised program they are held to `util::optimised_lines_are_near`, here, before any row reads `near` as `at`.
fn answered(program: &str, trace: &std::path::Path, env: &[(&str, &str)]) -> (Answer, String) {
    let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script", "explain"], env, 300);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let json: Value = serde_json::from_str(String::from_utf8_lossy(&r.stdout).lines().next().unwrap()).unwrap();
    let said = |l: &str| ["retrace:   left is ", "retrace:   left was "].iter().any(|s| l.starts_with(s));
    let text: Vec<String> = json["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).skip_while(|l| !said(l)).collect();
    // Of a word that is not named, a bracket doesn't give the number either: `a longer value (-21143 as i16)`. The one with an address stays.
    assert!(!text.iter().any(|l| l.contains("a longer value (-")), "{}", text.join("\n"));
    // Where only some bits of a byte are followed the last store left another number than theirs: `value after: 5` was said where 13 lay. It is said which bits have it.
    let last = &json["panics"][0]["operand"]["origin"]["last_write"];
    if let Some((first, end)) = last["bits"].as_array().map(|b| (b[0].as_u64().unwrap(), b[1].as_u64().unwrap())).filter(|(first, end)| first % 8 != 0 || end % 8 != 7) {
        assert!(last["value_after"].is_null() && last["value_before"].is_null(), "{last}: {}", text.join("\n"));
        if let (true, Some(after)) = (last["kind"] == "store", last["bits_after"].as_str()) {
            let bits = if first == end { format!("bit {first}") } else { format!("bits {first} to {end}") };
            assert!(text.iter().any(|l| l.starts_with(&format!("retrace:     value after: {after} in {bits}"))), "{last}: {}", text.join("\n"));
        }
    }
    util::optimised_lines_are_near(program, &text, &json["panics"]);
    (Answer { text, op: json["panics"][0]["operand"].clone() }, r.stderr)
}

/// The line of `file`, a source of the fixture (`rs/fields.rs`), that has the comment `marker`.
/// The sentence without `, cut before or when FILE:LINE ran`, whose line is not claimed; what stands after it stays, as where the number was read.
fn without_ran(l: &str) -> String {
    let Some((before, after)) = l.split_once(", cut before or when ") else { return l.to_string() };
    format!("{before}{}", after.split_once(" ran").map_or("", |(_, rest)| rest))
}

fn marker_line(file: &str, marker: &str) -> u64 {
    let source = std::fs::read_to_string(format!("{}/../retrace-guest/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.ends_with(&format!("// {marker}"))).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{marker} is on lines {found:?} of {file}") };
    line as u64
}

/// The line of rs/cuts.rs on which the function `name` is, for one that has no marker.
fn line_of_fn(name: &str) -> u64 { line_of(&format!("fn {name}(")) }

/// The one line of rs/cuts.rs that has `has`.
fn line_of(has: &str) -> u64 {
    let source = std::fs::read_to_string(format!("{}/../retrace-guest/{CUTS}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let found: Vec<usize> = source.lines().enumerate().filter(|(_, l)| l.contains(has)).map(|(i, _)| i + 1).collect();
    let &[line] = found.as_slice() else { panic!("{has} is on lines {found:?}") };
    line as u64
}

impl Answer {
    fn text(&self) -> String { self.text.join("\n") }

    /// That neither the text nor the JSON has these digits.
    fn never_has(&self, number: &str, of: &str) { assert!(!self.text().contains(number) && !self.op.to_string().contains(number), "{of}: {number}: {}", self.text()); }

    /// Whether a line begins with this number as a value, or says that something is a part of it or was computed from it. A line number, a position or an address is none.
    fn has_number(&self, number: &str) -> bool {
        self.text.iter().filter_map(|l| l.strip_prefix("retrace:")).any(|l| l.trim_start().starts_with(&format!("{number} "))
            || [" of ", " from "].iter().any(|w| l.split(w).skip(1).any(|r| r.split(|c: char| !c.is_ascii_digit()).next() == Some(number))))
    }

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

    /// How often the sentence `said` is there without a line, or with this one as the line by which its number had been cut.
    fn bare(&self, said: &str, (file, line): (&str, u64)) -> usize {
        let at = format!("{file}:{line} ran");
        let by = |rest: &str| rest.is_empty() || rest.starts_with(", cut before or when ") && rest.ends_with(&at);
        self.text.iter().filter(|l| l.strip_prefix("retrace:   ").and_then(|l| l.strip_prefix(said)).is_some_and(by)).count()
    }

    /// The line of the one statement `said, cut before or when FILE:LINE ran`: of the instruction by which the number had been cut. No proof has the line of the cut itself there, so none may be said to
    /// have cut or computed the number that `said` begins with.
    fn ran_line(&self, said: &str) -> u64 {
        assert!(self.lines_about(said.split(' ').next().unwrap()).is_empty(), "a line is said for {said:?}:\n{}", self.text());
        let found: Vec<&str> = self.text.iter().filter_map(|l| l.strip_prefix("retrace:   ")?.strip_prefix(said)?.strip_prefix(", cut before or when ")).collect();
        let &[one] = found.as_slice() else { panic!("{said:?} with `cut before or when`, once:\n{}", self.text()) };
        one.split_once(" ran").and_then(|(at, _)| at.rsplit(':').next()?.parse().ok()).unwrap_or_else(|| panic!("no line: {one}"))
    }

    /// The line that the text names in the one statement that starts with `said`.
    fn line_said(&self, said: &str) -> u64 {
        let found: Vec<&str> = self.text.iter().filter_map(|l| l.strip_prefix("retrace:   ")?.strip_prefix(said)).collect();
        let &[one] = found.as_slice() else { panic!("{said:?} once:\n{}", self.text()) };
        one.trim_end_matches(':').rsplit(':').next().and_then(|line| line.parse().ok()).unwrap_or_else(|| panic!("no line: {one}"))
    }

    /// The lines of rs/cuts.rs that the text names where it says something of the value: not those that wrote it last, those that called, or where the left side was read.
    fn lines_claimed(&self) -> Vec<u64> {
        let named = format!("{CUTS}:");
        let not = ["retrace:   ask: ", "retrace:   last write: ", "retrace:     called from ", "retrace:   left is ", "retrace:   left came from "];
        self.text.iter().filter(|l| !not.iter().any(|not| l.starts_with(not))).flat_map(|l| without_ran(l).split(named.as_str()).skip(1).map(str::to_string).collect::<Vec<_>>())
            .map(|after| after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()).collect()
    }

    /// The lines of rs/cuts.rs in the statements about `n`, at their end or before "on thread": what it is, where the answer stopped at it, and where the code computed it. `n` is what the assert had:
    /// "computed in" is of it until the first statement of a number, and after that of another one.
    fn lines_about(&self, n: &str) -> Vec<u64> {
        let of = [format!("retrace:   {n} "), format!("retrace:   could not follow it further: {n} ")];
        let named = format!("{CUTS}:");
        let mut before_any = true;
        self.text.iter().filter(|l| {
            before_any &= !l.strip_prefix("retrace:   ").is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit() || c == '-'));
            of.iter().any(|of| l.starts_with(of.as_str())) || before_any && l.starts_with("retrace:     computed in ")
        }).filter_map(|l| without_ran(l).rsplit_once(named.as_str())?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).collect()
    }

    /// Whether the text has `n` as a word of its own: a line, a position or an address can have the same digits.
    fn says_number(&self, n: &str) -> bool { self.text().split_whitespace().any(|word| word.trim_matches(['(', ')', ',', ':', '.', ';']) == n) }

    /// The line that the one sentence which starts with `said` has after `word`, `at` or `near`.
    fn line_said_by(&self, said: &str, word: &str) -> u64 {
        let found: Vec<&str> = self.text.iter().filter_map(|l| l.strip_prefix("retrace:   ")?.strip_prefix(said)).collect();
        let &[one] = found.as_slice() else { panic!("{said:?} once:\n{}", self.text()) };
        let place = one.rsplit_once(&format!(" {word} ")).unwrap_or_else(|| panic!("no `{word}`: {one}")).1;
        place.trim_end_matches(':').rsplit(':').next().and_then(|line| line.parse().ok()).unwrap_or_else(|| panic!("no line: {one}"))
    }

    /// The lines of each of `origin.steps`, which are of rs/fields.rs or of its parts in C.
    fn lines_of_steps(&self) -> Vec<Vec<u64>> {
        self.op["origin"]["steps"].as_array().into_iter().flatten().map(|s| s["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect()).collect()
    }

    /// That the last step is of `kind` and in `function`, with `read_in`, where it is given, as the function that read it there; and that the text says `line`,
    /// once, with the function that read it, which is where the step is, under it.
    fn is_in_the_code_of(&self, kind: &str, function: &str, read_in: Option<&str>, line: &str) { self.is_in_the_code_at(kind, function, read_in, line, None) }

    /// The same, where the sentence names the line that wrote the constant: `at` is its file and the marker there.
    fn is_in_the_code_at(&self, kind: &str, function: &str, read_in: Option<&str>, line: &str, at: Option<(&str, &str)>) {
        let step = self.op["origin"]["steps"].as_array().and_then(|s| s.last()).unwrap_or_else(|| panic!("no step:\n{}", self.text()));
        assert_eq!((step["kind"].as_str(), step["function"].as_str(), step["read_in"].as_str()), (Some(kind), Some(function), read_in), "{step}");
        let marked = at.map(|(file, marker)| (file, marker_line(file, marker)));
        let lines: Vec<u64> = step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect();
        assert_eq!(lines, marked.map(|(_, n)| n).into_iter().collect::<Vec<_>>(), "the line that wrote it, or none: {step}");
        let is = |said: &str| marked.map_or(said == line, |(file, n)| said.starts_with(&format!("{line} at ")) && said.ends_with(&format!("{file}:{n}")));
        let at: Vec<usize> = (0..self.text.len()).filter(|&i| is(&self.text[i])).collect();
        let &[at] = at.as_slice() else { panic!("{line:?} once:\n{}", self.text()) };
        let (n, k, reader) = (&step["position"][0], &step["position"][1], read_in.unwrap_or(function));
        assert_eq!(self.text[at + 1], format!("retrace:     in {reader} on thread 0, ({n}, {k})"), "{}", self.text());
    }
}

/// That a line of the answer says of a constant in cuts.rs' `function` the line that wrote it, at `marker`.
fn constant_at(a: &Answer, function: &str, marker: &str) {
    let (said, line) = (format!("a constant in the code of cuts::{function} at "), format!("{CUTS}:{}", marker_line(CUTS, marker)));
    assert!(a.text.iter().any(|l| l.contains(&said) && l.ends_with(&line)), "{said}{line}:\n{}", a.text());
}

/// A statement of the answer: how it starts, and the line it names, by its file and the marker there, where it names one.
type Said<'a> = (&'a str, Option<(&'a str, &'a str)>);

const RS: &str = "rs/fields.rs";
const C: &str = "c/fields_kind.c";

/// A statement of a row, or a step, as `build` says it: `[700, 3]` stands for constants that a debug build lists. An optimised one has numbers of the compiler's among them,
/// so it lists none, and has `words` there. `[ from 2 values|]` has the words of each build itself: nothing more is said by an optimised one where a comparison chose the numbers.
fn in_build(build: &str, said: &str, words: &str) -> String {
    match said.split_once('[').and_then(|(before, rest)| Some((before, rest.split_once(']')?))) {
        Some((before, (list, after))) => {
            let (list, words) = list.split_once('|').unwrap_or((list, words));
            format!("{before}{}{after}", if build.ends_with("optimised") { words } else { list })
        }
        None => said.to_string(),
    }
}
fn steps_in<const N: usize>(build: &str, steps: [&str; N]) -> [String; N] { steps.map(|step| in_build(build, step, "constants")) }

/// That the answer ends with these statements, and has no others between them.
fn ends_with(a: &Answer, build: &str, said: &[Said]) {
    let is = |l: &&String| l.starts_with("retrace:   last write: ") || l.starts_with("retrace:   could not ") || l.starts_with("retrace:   ") && !l.starts_with("retrace:    ") && !l.starts_with("retrace:   left ")
        && [" was computed from ", " was computed at ", " is a constant", " is bits ", " is bit ", " is the low ", " may be "].iter().any(|w| l.contains(w));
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

/// The answer with "a longer value" for the word of a C bitfield. That is one unit of storage, and whether an answer names it is left open. So it is of a constant in the code, which can as well
/// be a struct that the compiler put together: then the line and the part are asked for.
fn open(mut a: Answer, word: &str) -> Answer {
    let named = format!(" of {word}");
    for l in &mut a.text {
        // The other reading that a bracket after the word gives, `44393 (-21143 as i16)`, goes with it.
        let below = |rest: &str| rest.strip_prefix(" (").and_then(|r| r.split_once(')')).filter(|(b, _)| b.contains(" as i") || b.contains(" as u")).map_or(0, |(b, _)| 3 + b.len());
        while let Some(i) = l.find(&named) {
            let end = i + named.len();
            l.replace_range(i..end + below(&l[end..]), " of a longer value");
        }
    }
    a
}

/// `says` of a member of a C bitfield, whose word can be named.
fn says_of_a_member(mode: &str, word: &str, said: &[Said]) {
    for (build, program) in BOTH {
        let Some(a) = explained(program, mode) else { return };
        ends_with(&open(a, word), &format!("{mode} {build}"), said);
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
/// statement before it, where the value never was, so that line is said to be `near` and never `at`.
#[test]
fn a_unit_that_does_not_say_whether_it_is_optimised_gives_a_comparison_a_line_near() {
    let Some(a) = as_said(retrace_guest::FIELDS, "pick") else { return };
    let before = marker_line("c/fields_pick.c", "BEFORE");
    assert_eq!(a.steps(), ["constant 6"], "{}", a.text());
    let named: Vec<&String> = a.text.iter().filter(|l| l.contains(&format!("fields_pick.c:{before}"))).collect();
    assert!(named.len() == 1 && named[0].contains(" near ") && !named[0].contains(" at "), "{}", a.text());
    assert_eq!(a.text.iter().filter(|l| *l == util::NEAR).count(), 1, "{}", a.text());
    fn places(v: &Value, line: u64, found: &mut Vec<bool>) {
        match v {
            Value::Object(o) => {
                if o.get("line").and_then(Value::as_u64) == Some(line) { found.push(o.get("near").and_then(Value::as_bool) == Some(true)); }
                o.values().for_each(|v| places(v, line, found));
            }
            Value::Array(a) => a.iter().for_each(|v| places(v, line, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    places(&a.op, before, &mut found);
    assert!(!found.is_empty() && found.iter().all(|&near| near), "{}", a.op);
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

/// The digits of a number that was parsed are no numbers: '3' is 51, which is what the assert expected of the sum, and nothing says so of the 33 that they spell.
#[test]
fn a_character_is_not_the_number_the_assert_expected() {
    let Some(a) = explained(retrace_guest::FIELDS, "commas") else { return };
    assert_eq!(a.steps(), ["computed 50 from 17, 33"], "{}", a.text());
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
/// has the 5 in its place, as 80, which is no number of the program's.
#[test]
fn a_member_of_a_bitfield_is_followed_without_those_beside_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "kind") else { return };
        assert_eq!(a.steps(), ["constant 5"], "{build}: {}", a.text());
        a.is_in_the_code_at("constant", "_kind_of", None, "retrace:   5 may be bits 4 to 11 of a longer value, a constant in the code of _kind_of", Some((C, "KIND")));
        let step = &a.op["origin"]["steps"][0];
        assert_eq!((&step["of"], &step["bits"]), (&json!({"size": 4}), &json!([4, 11])), "{build}: {step}");
    }
}

/// With a system call between its store and its load the word has to be followed through memory, where a write of a member is a write of the whole word. The
/// member was taken out of it, which is said, and its last write is the one that made its bits, and not the later one that read them there and put them back.
#[test]
fn a_member_of_a_bitfield_that_was_in_memory_is_followed_to_the_write_of_its_own_bits() {
    says_of_a_member("crossed", "172113", &[("5 is bits 4 to 11 of a longer value", Some((C, "KINDIN"))), ("last write: _fill", Some((C, "FILLKIND"))), ("5 may be bits 4 to 11 of a longer value, a constant in the code of _fill", Some((C, "FILLKIND")))]);
}

/// A number that C takes the lowest bits off: the line that took them is said, and the number is followed, which another line made.
#[test]
fn a_number_that_loses_bits_is_followed_by_those_that_are_left() {
    // Optimised, the 42 is not named: the line, and the bits of a longer value.
    let Some(a) = explained(retrace_guest::FIELDS_O, "eighth") else { return };
    assert!(a.text().contains("retrace:   5 is bits 3 to 31 of a longer value at ") && a.lines_of("c/fields_kind.c").contains(&marker_line(C, "EIGHTH")) && !a.says_number("42"), "{}", a.text());
    let Some(a) = explained(retrace_guest::FIELDS, "eighth") else { return };
    ends_with(&a, "debug", &[("5 is bits 3 to 31 of 42", Some((C, "EIGHTH"))), ("last write: fields::main", Some((RS, "EIGHTHFROM"))), ("42 was computed from [40]", Some((RS, "EIGHTHFROM")))]);
}

/// A struct of three fields in one register: the field beside `code` was computed from a 6, which is not what 500 was made of.
#[test]
fn a_field_is_not_made_of_the_field_beside_it_in_a_register() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "status") else { return };
        assert_eq!(a.steps(), ["constant 500"], "{build}: {}", a.text());
        a.is_in_the_code_at("constant", "fields::status", None, "retrace:   500 is a constant in the code of fields::status", (build == "debug").then_some((RS, "STATUSCODE")));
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
fn computed_in_its_place_in(builds: &[(&str, &str)], mode: &str, steps: &[&str], value: &str, line: &str, end: &str) {
    for &(build, program) in builds {
        let lines: &[&str] = if build == "optimised" { &[line, end] } else { &[line] };
        let Some(a) = explained(program, mode) else { return };
        assert_eq!(a.steps(), steps.iter().map(|step| in_build(build, step, "constants")).collect::<Vec<_>>(), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], lines.iter().map(|l| marker_line("rs/fields.rs", l)).collect::<Vec<_>>(), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][0]["inputs"][0]["size"].as_u64().unwrap_or(1), 1, "{build}: the field is a byte");
        // The line of the statement comes from `own_lines` and not from the place that the text names: in the optimised build it is `near` like that one.
        assert!(a.op["origin"]["steps"][0]["lines"].as_array().unwrap().iter().all(|l| l["near"].as_bool() == (build == "optimised").then_some(true)), "{build}: {}", a.op);
        let (said, line) = (format!("retrace:   {} at ", in_build(build, value, "constants in the code")), format!("rs/fields.rs:{}", marker_line("rs/fields.rs", lines[lines.len() - 1])));
        assert_eq!(a.text.iter().filter(|l| l.starts_with(&said) && l.ends_with(&line)).count(), 1, "{build}: {said}..{line}: {}", a.text());
    }
}

/// And the other field of that struct, through memory: 7 is made of the 6, and not of the 500.
#[test]
fn a_field_that_was_computed_is_made_of_its_own_input() { computed_in_its_place_in(&BOTH[..1], "level", &["computed 7 from [6]"], "7 was computed from [6]", "LEVEL", "STATED"); }

#[test]
#[ignore = "optimised, the line of the statement that computed the field is not said"]
fn a_field_that_was_computed_is_made_of_its_own_input_in_optimised_code() { computed_in_its_place_in(&BOTH[1..], "level", &["computed 7 from [6]"], "7 was computed from [6]", "LEVEL", "STATED"); }

/// The month is put in one word with the year and the day, which are no inputs of it.
#[test]
fn a_field_that_was_added_to_in_its_word_has_one_input() { computed_in_its_place_in(&BOTH[..1], "date", &["computed 6 from 4", "constant 4"], "6 was computed from 4", "MONTH", "DATED"); }

#[test]
#[ignore = "optimised, the line of the statement that computed the field is not said"]
fn a_field_that_was_added_to_in_its_word_has_one_input_in_optimised_code() { computed_in_its_place_in(&BOTH[1..], "date", &["computed 6 from 4", "constant 4"], "6 was computed from 4", "MONTH", "DATED"); }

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

/// A sum of which only the lowest byte was kept, 201 of 457, is said to be that, and 457 is 500 less 43. The optimised build subtracts in four bytes, as it does
/// where a shorter number lies beside others, so nothing says that all of the 457 is one number: it is a longer value, and the line of the sum is said. The line that asked for the cast,
/// SHORTER, cut nothing.
#[test]
fn a_number_that_was_made_shorter_is_said_to_be_the_low_byte_of_the_sum() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "cast") else { return };
        let of = a.text.iter().filter(|l| l.starts_with("retrace:   201 is the low byte of ")).collect::<Vec<_>>();
        assert!(!of.is_empty() && !of.iter().any(|l| l.contains(&format!("{RS}:{}", marker_line(RS, "SHORTER")))), "{build}: {}", a.text());
        assert!(of.iter().all(|l| [" of 457", " of a longer value"].iter().any(|of| l["retrace:   201 is the low byte".len()..].starts_with(of))), "{build}: {}", a.text());
        assert!(a.lines_of(RS).contains(&marker_line(RS, "TOTAL")), "{build}: {}", a.text());
        if build == "debug" {
            ends_with(&a, build, &[("457 was computed from 500", Some((RS, "TOTAL")))]);
            assert_eq!(a.steps(), ["part 201", "computed 457 from 500"], "{}", a.text());
            assert_eq!(a.lines_of_steps(), [[marker_line(RS, "CAST")], [marker_line(RS, "TOTAL")]], "{}", a.text());
        }
    }
}

/// Four bits of a word in Rust, which are taken out of it as C takes a member of a bitfield.
#[test]
fn bits_that_rust_takes_out_of_a_number_are_said_to_be_some_of_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "digit") else { return };
        assert_eq!(a.steps()[0], "part 9", "{build}: {}", a.text());
        let step = &a.op["origin"]["steps"][0];
        // The optimised build may leave open what the four bits are of.
        let named = build == "debug" || a.text().contains("9 is bits 0 to 3 of 457 at ");
        if named { assert_eq!((&step["of"], &step["bits"]), (&json!({"value": "457", "size": 4}), &json!([0, 3])), "{build}: {step}"); }
        assert_eq!(a.lines_of_steps()[0], [marker_line(RS, "DIGIT")], "{build}: {}", a.text());
        let (start, end) = (if named { "retrace:   9 is bits 0 to 3 of 457 at " } else { "retrace:   9 is bits 0 to 3 of a longer value at " }, format!("/{RS}:{}", marker_line(RS, "DIGIT")));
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
    says_of_a_member("block", "172113", &[("6 was computed from 5, bits 4 to 11 of a longer value,", Some((C, "COPIEDKIND"))), ("last write: _fill", Some((C, "FILLKIND"))), ("5 may be bits 4 to 11 of a longer value, a constant in the code of _fill", Some((C, "FILLKIND")))]);
    for (build, program) in BOTH {
        let Some(a) = explained(program, "rest") else { return };
        assert_eq!(a.steps()[0], "computed 10 from 9", "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line("c/fields_kind.c", "REST")], "{build}: {}", a.text());
    }
}

/// A struct that is passed in one register looks the same as a number that loses its upper half. Nothing shows which of the two it is, so what the register has,
/// the 11th of April 2025, is said in neither build; the year is, and the line that added 1 to it.
#[test]
fn the_lowest_field_of_a_struct_in_a_register_is_not_said_to_be_the_low_bytes_of_a_number() {
    let word = (11 << 24 | 4 << 16 | 2025).to_string();
    for (build, program) in BOTH {
        let Some(a) = explained(program, "year") else { return };
        assert_eq!(a.steps()[0], "computed 2026 from 2025", "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(RS, "YEAR")], "{build}: {}", a.text());
        assert!(!a.text().contains(&word) && !a.op.to_string().contains(&word), "{build}: {}", a.text());
    }
}

/// The same of several inputs, which the text lists. That the assert expected 2025 is said of the year; nothing knows what it expected in the optimised build.
#[test]
fn each_of_several_inputs_is_said_without_the_struct_it_is_in() {
    let words = [11 << 24 | 4 << 16 | 2025, 2 << 24 | 1 << 16 | 1970].map(|w: u32| w.to_string());
    for (build, program) in BOTH {
        let Some((a, stderr)) = util::where_more_is_left(|| explained_with(program, &["years"], &[])) else { return };
        // Optimised, the year is counted up in a register that has the whole date. The net can't tell that from a number of 4 bytes, and says so of this step and of no other.
        let left: Vec<&str> = stderr.lines().filter(|l| l.contains(util::LEFT_MORE)).collect();
        assert!(left.len() <= usize::from(build == "optimised") && left.iter().all(|l| l.contains("3995 was computed, of the 218435483 ")), "{build}: {left:?}");
        assert_eq!(a.steps()[0], "computed 3995 from 2025, 1970", "{build}: {}", a.text());
        for word in &words { assert!(!a.text().contains(word) && !a.op.to_string().contains(word), "{build}: {word}: {}", a.text()); }
        let inputs = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap();
        for (input, value) in inputs.iter().zip(["2025", "1970"]) {
            let is_expected = build == "debug" && value == "2025";
            assert_eq!(input["expected"], is_expected, "{build}: {input}");
            let expected = if is_expected { ", the value the assert expected" } else { "" };
            let said = format!("retrace:     {value} (2 bytes at {}){expected}", input["address"].as_str().unwrap());
            assert_eq!(a.text.iter().filter(|l| l.starts_with(&said)).count(), 1, "{build}: {said}: {}", a.text());
        }
    }
}

/// A field that is higher up in the register is the input, and the struct that the register has is no number.
#[test]
fn a_field_that_is_not_the_lowest_in_a_register_is_said_without_the_struct_it_is_in() {
    let words = [11 << 24 | 4 << 16 | 2025, 2 << 24 | 1 << 16 | 1970].map(|w: u32| w.to_string());
    for (build, program) in BOTH {
        let Some(a) = explained(program, "months") else { return };
        assert_eq!(a.steps()[0], "computed 5 from 4, 1", "{build}: {}", a.text());
        for word in &words { a.never_has(word, build); }
        for input in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap() {
            let said = format!("retrace:     {} (1 byte at {})", input["value"].as_str().unwrap(), input["address"].as_str().unwrap());
            assert_eq!(a.text.iter().filter(|l| l.starts_with(&said)).count(), 1, "{build}: {said}: {}", a.text());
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
                let line = format!("{RS}:{}", marker_line(RS, "MAJORMADE"));
                assert_eq!(a.text.iter().filter(|l| l.starts_with(&format!("{said} at ")) && l.ends_with(&line)).count(), 1, "{mode} {build}: {said} at {line}: {}", a.text());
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

/// A byte of a number that the program packs by hand, 0xff81_8000. The code would have four bytes beside each other as the same constant, so of the constant only the byte is said, and the number
/// is lost there. Where the byte was read, 4286676992 tells its place in what was read.
#[test]
fn a_byte_of_a_constant_is_the_input_and_not_the_constant() {
    for ((build, program), function) in BOTH.into_iter().zip(["fields::teal", "fields::main"]) {
        let Some(a) = explained(program, "teal") else { return };
        let a = open(a, "4286676992 (-8290304 as i32)");
        let constant = format!("129 may be bits 16 to 23 of a longer value, a constant in the code of {function}");
        ends_with(&a, build, &[("128 was computed from 129, bits 16 to 23 of a longer value,", Some((RS, "BLUE"))), ("last write: fields::main", Some((RS, "TEAL"))), (&constant, None)]);
        // The register has 65408 after `as u8 - 1`, in both builds, and that is no number of the program's.
        assert_eq!(a.steps(), ["computed 128 from 129", "constant 129"], "{build}: {}", a.text());
        assert!(!a.text().contains("65408"), "{build}: {}", a.text());
        a.is_in_the_code_of("constant", function, None, &format!("retrace:   {constant}"));
    }
}

/// 14 was added to the last byte of the word, by an instruction whose constant is in a register, as 14 << 24. The year in the lower half is not made of it. The
/// word is a struct, the 25th of April 2025, and the 11th before the 14 days: as one number it is nothing that the program has, and neither the text nor the JSON
/// says it.
#[test]
fn a_constant_that_is_added_to_a_higher_field_is_no_input_of_a_lower_one() {
    let words = [25, 11].map(|day: u32| (day << 24 | 4 << 16 | 2025).to_string());
    for (build, program) in BOTH {
        let Some((a, stderr)) = util::where_more_is_left(|| explained_with(program, &["due"], &[])) else { return };
        // Optimised, the year is counted up in a register that has the whole date. The net can't tell that from a number of 4 bytes, and says so of this step and of no other.
        let left: Vec<&str> = stderr.lines().filter(|l| l.contains(util::LEFT_MORE)).collect();
        assert!(left.len() <= usize::from(build == "optimised") && left.iter().all(|l| l.contains("2026 was computed, of the 419694570 ")), "{build}: {left:?}");
        assert_eq!(a.steps(), ["computed 2026 from 2025", "constant 2025"], "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps()[0], [marker_line(RS, "YEAR")], "{build}: {}", a.text());
        for word in &words { assert!(!a.text().contains(word) && !a.op.to_string().contains(word), "{build}: {word}: {}", a.text()); }
    }
}

/// Four equal bytes are made by one multiplication, by 0x01010101: each of them is the byte that was multiplied, and is no sum of the four.
#[test]
fn a_byte_that_was_put_in_a_word_four_times_is_that_byte() {
    for (build, program) in BOTH {
        let Some(mut a) = explained(program, "gray") else { return };
        // The multiplication is the compiler's, and the program has an array.
        a.never_has("117901063", build);
        for l in &mut a.text { *l = l.replace(", bits 16 to 23 of a longer value,", ""); }
        ends_with(&a, build, &[("8 was computed from 7", Some((RS, "BRIGHTER"))), ("last write: fields::main", Some((RS, "GRAYS"))), ("7 was computed from [6]", Some((RS, "GRAY")))]);
    }
}

/// The last of four bytes is a constant that an instruction set in its place. Optimised, that is an `orr` of 0xff000000, a number that the program doesn't have.
#[test]
fn a_byte_that_the_code_set_beside_computed_ones_is_the_codes() {
    for (program, said, at) in [(retrace_guest::FIELDS, "255 is a constant in the code of fields::opaque", Some((RS, "OPAQUEFULL"))), (retrace_guest::FIELDS_O, "255 may be bits 24 to 31 of a longer value, a constant in the code of fields::opaque", None)] {
        let Some(a) = explained(program, "alpha") else { return };
        a.never_has("4278190080", "alpha");
        assert_eq!(a.steps(), ["constant 255"], "{}", a.text());
        a.is_in_the_code_at("constant", "fields::opaque", None, &format!("retrace:   {said}"), at);
    }
}

/// The upper part of a number: the line that took it out is said, and the number it was taken from, and the code has the number and not the part. Where a
/// division was one, in the debug build, the number was an input of it.
#[test]
fn the_upper_part_of_a_number_is_taken_out_of_it_at_its_own_line() {
    // 0x336699 is a number here, and can as well be the four bytes 0x99, 0x66, 0x33 and 0, which a build has as the same constant. So the number is lost, and the line is not.
    for (build, program) in BOTH {
        let Some(a) = explained(program, "red") else { return };
        ends_with(&a, &format!("red {build}"), &[("51 is bits 16 to 23 of a longer value", Some((RS, "RED"))), ("last write: fields::main", Some((RS, "REDFROM"))), ("51 may be bits 16 to 23 of a longer value, a constant in the code of fields::main", (build == "debug").then_some((RS, "REDFROM")))]);
    }
    // The same of 7 << 32 | 9 and the two numbers 9 and 7.
    for (build, program) in BOTH {
        let Some(a) = explained(program, "tall") else { return };
        ends_with(&a, &format!("tall {build}"), &[("7 is bits 32 to 63 of a longer value", Some((RS, "TALL"))), ("last write: fields::main", Some((RS, "TALLFROM"))), ("7 may be bits 32 to 63 of a longer value, a constant in the code of fields::main", (build == "debug").then_some((RS, "TALLFROM")))]);
    }
    let [divided, shifted] = [retrace_guest::FIELDS, retrace_guest::FIELDS_O].map(|program| explained(program, "hundreds"));
    let (Some(divided), Some(shifted)) = (divided, shifted) else { return };
    ends_with(&divided, "debug", &[("1 was computed from 500", Some((RS, "HUNDREDS"))), ("last write: fields::main", Some((RS, "HUNDREDSFROM"))), ("500 is a constant in the code of fields::main", Some((RS, "HUNDREDSFROM")))]);
    ends_with(&shifted, "optimised", &[("1 is bits 8 to 31 of a longer value", Some((RS, "HUNDREDS"))), ("last write: fields::main", Some((RS, "HUNDREDSFROM"))), ("1 may be bits 8 to 31 of a longer value, a constant in the code of fields::main", None)]);
}

/// Fields that Rust code packs in a word by hand: the last write of one is its own setter, and not a later one that read the word and put it back with another
/// field changed, by bits and by whole bytes. Optimised, a load of the one byte takes nothing out of the word.
#[test]
fn a_field_that_is_packed_by_hand_was_written_by_its_own_setter() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "packed") else { return };
        ends_with(&a, &format!("packed {build}"), &[("last write: fields::Packed::set_kind", Some((RS, "SETKIND"))), ("5 is a constant in the code of fields::main", (build == "debug").then_some((RS, "PACKEDMADE")))]);
    }
    says("tinted", &[("last write: fields::Packed::set_green", Some((RS, "SETGREEN"))), ("6 is a constant in the code of fields::main", None)]);
    let Some(a) = explained(retrace_guest::FIELDS, "packed") else { return };
    assert_eq!((a.steps(), a.lines_of_steps()[0].clone()), (vec!["part 5".into(), "constant 5".into()], vec![marker_line(RS, "GETKIND")]), "{}", a.text());
}

/// Two members of one word that are added are two inputs, each with its own bits.
#[test]
fn two_members_of_a_word_that_are_added_are_two_inputs() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "added") else { return };
        // The sentence has no line of its own, the answer has it.
        ends_with(&a, build, &[("6 was computed from 2 values:", None)]);
        assert_eq!(a.lines_of_steps()[0], [marker_line(C, "ADDED")], "{build}: {}", a.text());
        assert_eq!(a.steps(), ["computed 6 from 1, 5"], "{build}: {}", a.text());
        for (input, bits) in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().zip([[0, 3], [4, 11]]) {
            assert_eq!(input["bits"], json!(bits), "{build}: {input}");
        }
    }
}

/// The other bits of a byte were changed twice before it was copied. No line of those is one that the bit was taken out at, or was made at, and none is named.
/// Optimised, the code has the byte in a word of four, and a number that they make isn't one of the program's.
#[test]
fn a_change_of_the_other_bits_of_a_number_is_not_named() {
    // The type of the bit is in the debug info of the optimised build alone, and says that the byte has no sign.
    let changed = |byte| [(byte, Some((RS, "LASTBIT"))), ("last write: fields::main", Some((RS, "FLIPCOPY")))];
    let from: [&[Said]; 2] = [&[("last write: fields::main", Some((RS, "FLIPPEDFROM"))), ("1 is bit 0 of 255, a constant in the code of fields::main", Some((RS, "FLIPPEDFROM")))],
                              &[("1 may be bit 8 of a longer value, a constant in the code of fields::main", None)]];
    for ((build, program), from) in BOTH.into_iter().zip(from) {
        let Some(a) = explained(program, "flipped") else { return };
        a.never_has("151518981", build);
        // Optimised, the 253 may be left open and is right where it is said.
        let of = if build == "optimised" && a.text().contains("1 is bit 0 of 253 at ") { "1 is bit 0 of 253" } else { "1 is bit 0 of a longer value" };
        let mut said = [&changed(of)[..], from].concat();
        // So is the 255 that main wrote, in the debug build.
        let open = "1 may be bit 0 of a longer value, a constant in the code of fields::main";
        if build == "debug" && a.text().contains(open) { *said.last_mut().unwrap() = (open, Some((RS, "FLIPPEDFROM"))); }
        ends_with(&a, build, &said);
    }
}

/// An optimised build copies numbers of the code sixteen bytes at a time, and the block has them side by side: what is known of one is that it is in there.
#[test]
fn a_number_that_was_copied_in_a_block_of_the_code_is_said_to_be_in_one() {
    for ((build, program), last) in BOTH.into_iter().zip(["71234 is a constant in the code of fields::main", "71234 is in a block of constants in the code of fields::main"]) {
        let Some(a) = explained(program, "words") else { return };
        assert_eq!(a.steps(), ["computed 71235 from 71234", "constant 71234"], "{build}: {}", a.text());
        // Without optimisation the number is written by itself, and its line is said.
        let (said, line) = (format!("retrace:   {last}"), format!("{RS}:{}", marker_line(RS, "WORDS")));
        assert!(a.text.iter().any(|l| if build == "debug" { l.starts_with(&format!("{said} at ")) && l.ends_with(&line) } else { *l == said }), "{build}: {}", a.text());
        assert_eq!(a.op["origin"]["steps"][1]["block"], if build == "debug" { Value::Null } else { Value::Bool(true) }, "{build}: {}", a.op);
    }
}

/// Three times a number is it and twice it, of one register: one input, of which all the bits were used up to the ones that are followed.
#[test]
fn a_byte_of_a_number_that_was_read_twice_has_one_input() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "thrice") else { return };
        ends_with(&a, &format!("thrice {build}"), &[("11 was computed from 1000", Some((RS, "THRICE"))), ("last write: fields::main", Some((RS, "THRICEFROM"))), ("1000 is a constant in the code of fields::main", (build == "debug").then_some((RS, "THRICEFROM")))]);
    }
}

/// The remainder by 8 of a number below 0 is made of all of it. Optimised, the last three bits are taken of it and of what it negates to, and its sign says which.
#[test]
fn a_remainder_of_a_negative_number_is_no_part_of_it() {
    for (build, program) in BOTH {
        let Some(a) = explained(program, "modulo") else { return };
        let made = if build == "debug" { "-1 was computed from -1888569993" } else { "-1 was computed from -1888569993 (2406397303 as u32)" };
        // The division of the debug build tells the sign, and what the optimised one has in its place does not.
        let constant = if build == "debug" { "-1888569993 is a constant in the code of fields::main" } else { "-1888569993 (2406397303 as u32) is a constant in the code of fields::main" };
        ends_with(&a, build, &[(made, Some((RS, "MODULO"))), ("last write: fields::main", Some((RS, "MODULOFROM"))), (constant, (build == "debug").then_some((RS, "MODULOFROM")))]);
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
        // 83 is the code of a letter, too, and what is said of it is true of both.
        assert!(a.text.iter().any(|l| l.starts_with("retrace:   4294967213 was computed from the byte 83 at 0x") && l.ends_with(&format!("/{RS}:{}", marker_line(RS, "NEGATED")))), "{build}: {}", a.text());
        ends_with(&a, build, &[("last write: fields::more", Some((RS, "NEGATEDFROM"))), ("83 was computed from [80]", Some((RS, "NEGATEDFROM")))]);
    }
}

/// A bit of a number that an optimised build repeats over sixteen bytes by one instruction: 0 is no constant of the code's, and the number that it is a bit of is. That is 76. The debug build has it
/// in a constant of 4 bytes, which could be a struct, and doesn't say it. Of the sixteen bytes one is followed, and that is one number.
#[test]
fn a_bit_of_a_number_that_the_code_repeats_is_said_to_be_of_it() {
    for ((build, program), last) in BOTH.into_iter().zip(["0 may be bit 0 of a longer value, a constant in the code of fields::eight", "0 is bit 0 of 76, in a block of constants in the code of fields::eight"]) {
        let Some(a) = explained(program, "repeated") else { return };
        assert_eq!(a.steps().last().map(String::as_str), Some("constant 0"), "{build}: {}", a.text());
        assert!(a.text.iter().any(|l| l == &format!("retrace:   {last}")), "{build}: {}", a.text());
    }
}

/// Twice a number below 0, which is half of a number of the code's: the shift had all of it, and what it lost is the sign's copy. The line that took the half out is named where the
/// program had stored the half.
#[test]
fn half_of_a_constant_is_said_at_the_line_that_took_it_out() {
    for ((build, program), took) in BOTH.into_iter().zip([None, Some("HALFBELOW")]) {
        let Some(a) = explained(program, "signed") else { return };
        // The constant can as well be a struct that the compiler put together, so its number may be left out.
        let a = open(a, "-1886413407");
        assert_eq!(a.steps().first().map(String::as_str), Some("computed -57570 from -28785"), "{build}: {}", a.text());
        assert_eq!(a.line_said("-57570 was computed from -28785 (4294938511 as u32) at "), marker_line(RS, "TWICE"), "{build}: {}", a.text());
        assert_eq!(a.text().contains("-28785 is bits 16 to 31 of a longer value at "), took.is_some(), "{build}: {}", a.text());
        if let Some(took) = took { assert_eq!(a.line_said("-28785 is bits 16 to 31 of a longer value at "), marker_line(RS, took), "{build}: {}", a.text()); }
        assert!(a.steps().last().is_some_and(|step| step == "constant -28785"), "{build}: {:?} {}", a.steps(), a.text());
    }
}

const CUTS: &str = "rs/cuts.rs";
const BOTH_CUTS: [(&str, &str); 2] = [("debug", retrace_guest::CUTS), ("optimised", retrace_guest::CUTS_O)];

/// A `-` that only lies before the digits is not the number's.
#[test]
fn a_minus_of_another_text_is_not_said() {
    let Some(a) = explained(BOTH_CUTS[0].1, "dashes") else { return };
    assert!(!a.text().contains("-301"), "{}", a.text());
}

/// Each of these with both builds of rs/cuts.rs. The C functions are the same in both, and what calls them and reads what they left is not. A test that fails shows the build that it was at.
fn in_both<T: Copy, const N: usize>(modes: [T; N]) -> impl Iterator<Item = (T, &'static str)> {
    BOTH_CUTS.into_iter().flat_map(move |(build, program)| modes.into_iter().map(move |mode| {
        println!("asked of the {build} build:");
        (mode, program)
    }))
}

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

/// 4148 and 52 have the same last byte, which is all that has to be followed of 52: the operation that made one of the other changed only what is above it. Which numbers the optimised build made 4148 of
/// is not listed, and that they were constants is only said of `minus`, where nothing else is known to have decided it.
#[test]
fn an_operation_that_changed_what_is_above_the_last_byte_made_the_number() {
    for (mode, line, made) in [("flipped", "FLIPPED", "4148 was computed[ from 2 values|]"), ("cleared", "CLEARED", "4148 was computed[ from 2 values|]"), ("minus", "MINUS", "4148 was computed from [2 values]")] {
        cut(mode, &[("52 was computed from 4148", Some((CUTS, line))), ("last write: cuts::fill", Some((CUTS, "FILL"))), (made, Some((CUTS, "FILL")))]);
    }
}

/// The same of a product that came to the function that cut it as an argument. Optimised, it came in a register, where a struct of as many bytes looks the same, and nothing followed says which it
/// is. So the longer number isn't said, and neither is the line of its product (MADE): both would be right here, and are lost.
fn cut_an_argument(mode: &str, (value, part): (&str, &str), marker: &str, debug: &[Said]) {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, mode) else { return };
        if build == "debug" {
            ends_with(&a, &format!("{mode} debug"), debug);
            continue;
        }
        assert_eq!(a.line_said(&format!("{value} is the {part} of a longer value at ")), marker_line(CUTS, marker), "{mode}: {}", a.text());
        assert!(a.text().contains(&format!("{value} may have been a number of its own in a longer value")) && !a.text().contains("was computed from"), "{mode}: {}", a.text());
    }
}

/// `cut_an_argument` for a product of 8 bytes of which `marker`'s line kept 4. In the debug build that line is not said: 4 of 8 bytes, and nothing there shows that they were cut and not copied.
/// Version 0.5.2 never said it, and it is owed. No other line is accepted in its place.
fn cut_to_4_bytes(mode: &str, marker: &str) {
    let cut = "223695 is the low 4 bytes of 12885125583";
    let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
    let at = a.text().contains(&format!("{cut} at ")).then_some((CUTS, marker));
    ends_with(&a, &format!("{mode} debug"), &[(cut, at), ("12885125583 was computed from 2 values", Some((CUTS, "MADE")))]);
    let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
    assert_eq!(a.line_said("223695 is the low 4 bytes of a longer value at "), marker_line(CUTS, marker), "{mode}: {}", a.text());
    assert!(a.text().contains("223695 may have been a number of its own in a longer value") && !a.text().contains("was computed from"), "{mode}: {}", a.text());
}

/// A cast that is put straight into a struct in a register: the instruction puts the neighbour in the place of the number's upper half.
#[test]
fn a_number_that_was_cut_as_it_was_put_in_a_struct_is_said_at_the_struct() {
    for (mode, line) in [("pack", "PACK"), ("packhi", "PACKHI")] { cut_to_4_bytes(mode, line); }
    // Without optimisation it is what `over` returned that is cut, by the assert's `p as u16`: 0x3_0000_69cf with a 9 put in.
    // Of `parts` the line of the cut is not said: the ignored row below.
    let Some(a) = explained(BOTH_CUTS[0].1, "parts") else { return };
    ends_with(&a, "parts debug", &[("13395 is the low 2 bytes of 210003", None), ("210003 was computed from 2 values", Some((CUTS, "MADE")))]);
    // Without optimisation the line of the cut has `ran` after it.
    let Some(a) = explained(BOTH_CUTS[0].1, "over") else { return };
    assert_eq!(a.ran_line("27087 is the low 2 bytes of 12885518799"), marker_line(CUTS, "OVERLOW"), "{}", a.text());
    cut_an_argument("over", ("27087", "low 2 bytes"), "OVER", &[("last write: cuts::main", Some((CUTS, "OVERLOW"))), ("12885518799 was computed from 2 values", Some((CUTS, "OVER")))]);
}

#[test]
#[ignore = "parts: the line that cut the number as it was put in the struct is not said"]
fn a_part_of_a_struct_is_said_at_the_line_that_made_the_struct() {
    cut_an_argument("parts", ("13395", "low 2 bytes"), "PARTS", &[("13395 is the low 2 bytes of 210003", Some((CUTS, "PARTS"))), ("210003 was computed from 2 values", Some((CUTS, "MADE")))]);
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
    cut_an_argument("keep8", ("52", "low byte"), "KEEP8", &[("52 is the low byte of 2100", Some((CUTS, "KEEP8"))), ("2100 was computed from 2 values", Some((CUTS, "MADE")))]);
    // Optimised, the 300 of `sum8` is not named: the byte is of a longer value, at the line.
    let Some(a) = explained(retrace_guest::CUTS_O, "sum8") else { return };
    assert!(a.text().contains("retrace:   44 is the low byte of a longer value at ") && a.lines_of(CUTS).contains(&marker_line(CUTS, "SUM8")) && !a.says_number("300"), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS, "sum8") else { return };
    ends_with(&a, "debug", &[("44 is the low byte of 300", Some((CUTS, "SUM8"))), ("300 was computed from 2 values", Some((CUTS, "SUM8")))]);
}

/// An input's value, and what it is as a number with a sign where nothing tells.
type Signed = (String, Option<String>);

/// The inputs of the first computed step of a mode of rs/cuts.rs.
fn operands(program: &str, mode: &str, line: &str) -> Option<(Answer, Vec<Signed>)> {
    let a = explained(program, mode)?;
    let steps = a.op["origin"]["steps"].as_array().cloned().unwrap_or_default();
    let step = steps.iter().find(|s| s["kind"] == "computed").unwrap_or_else(|| panic!("{}", a.text()));
    assert_eq!(step["lines"][0]["line"], marker_line(CUTS, line), "{}", a.text());
    let inputs = step["inputs"].as_array().unwrap().iter().map(|i| (i["value"].as_str().unwrap().to_string(), i["as_signed"].as_str().or(i["as_unsigned"].as_str()).map(String::from))).collect();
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
        let (first, said) = if build == "debug" { (("3000000000".to_string(), Some("-1294967296".to_string())), "3000000000 (-1294967296 as i32)") } else {
            // The reading by the type comes first.
            (("-1294967296".to_string(), Some("3000000000".to_string())), "-1294967296 (3000000000 as u32)")
        };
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

/// The last byte of a product, by a function that hands all of it back, or is only a `ret`: `main`, which stores the byte, didn't cut the number, and its line is not said for that.
#[test]
fn a_load_of_the_last_byte_is_said_to_have_read_that() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "loaded") else { return };
        // Optimised, the 2100 can be left open: then the line that is known to have calculated it is said, and no other.
        if build == "optimised" && a.text().contains("52 is the low byte of a longer value, computed in cuts::made at ") {
            assert_eq!(a.lines_claimed(), [marker_line(CUTS, "MADE")], "{}", a.text());
            continue;
        }
        ends_with(&a, build, &[("2100 was computed from 2 values", Some((CUTS, "MADE")))]);
        assert_eq!(a.steps(), ["part 52", "computed 2100 from 700, 3"], "{build}: {}", a.text());
        reads_at(&a, build, "LOADED");
        assert!(!a.text().contains("computed in"), "{build}: neither line is known to have made 52: {}", a.text());
    }
}

/// The line that cut the value of a mode in the debug build, which 0.5.2 names.
fn named_before(mode: &str, marker: &str) {
    let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
    assert!(a.lines_claimed().contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
}
#[test]
fn a_load_of_the_last_byte_in_unoptimised_code_has_its_line() { named_before("loaded", "LOADED"); }
#[test]
#[ignore = "M67 lost a line that 0.5.2 names, in debug builds: the cast of a number that was turned back to its own order (`computed in cuts::wire_low at LINE`)"]
fn a_cast_of_a_number_that_was_turned_back_has_its_line_in_unoptimised_code() { named_before("wirelow", "WIRELOW"); }
#[test]
#[ignore = "M67 lost a line that 0.5.2 names, in debug builds: the cast of a member of a struct that came in a register (`computed in cuts::hi_low at LINE`)"]
fn a_cast_of_a_member_in_a_register_has_its_line_in_unoptimised_code() { named_before("hilow", "HILOW"); }
#[test]
#[ignore = "slot64: the line of the mask is not said, which 0.5.2 names"]
fn a_mask_of_8_bytes_that_left_the_lower_half_has_its_line_in_unoptimised_code() { named_before("slot64", "SLOT64"); }

/// A number that was put away for a call and came back after it: that load has the call's line, which is not said to have read it.
#[test]
fn a_number_that_was_kept_over_a_call_is_not_said_to_have_been_read_at_the_call() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "loadover") else { return };
        assert!(a.says_number("52"), "{build}: {}", a.text());
        // Optimised, the line of the call is named: the ignored row below.
        if build == "debug" { assert!(!a.lines_claimed().contains(&marker_line(CUTS, "LOADPAUSE")), "{build}: {}", a.text()); }
        assert!(!a.text().contains(", read in "), "{build}: {}", a.text());
    }
}

#[test]
#[ignore = "-O: a function that only saved a register for its caller is named as a copy (guide); a rule against it would take true lines from other programs"]
fn a_number_that_was_kept_over_a_call_is_not_said_to_have_been_read_at_the_call_in_optimised_code() {
    let Some(a) = explained(BOTH_CUTS[1].1, "loadover") else { return };
    assert!(a.says_number("52") && !a.lines_claimed().contains(&marker_line(CUTS, "LOADPAUSE")), "{}", a.text());
    assert!(!a.text().contains(", read in "), "{}", a.text());
}

/// That the first step names no line that cut its number, and in the unoptimised build says that of `marker` as the one that read it.
fn reads_at(a: &Answer, build: &str, marker: &str) {
    let line = marker_line(CUTS, marker);
    assert_eq!(a.lines_of_steps()[0], [0u64; 0], "{build}: no instruction cut it: {}", a.text());
    assert_eq!(a.op["origin"]["steps"][0]["read_at"]["line"].as_u64(), (build == "debug").then_some(line), "{build}: {}", a.op);
    let said = a.text.iter().filter(|l| l.contains(", read in cuts::") && l.ends_with(&format!("{CUTS}:{line}"))).count();
    assert_eq!(said, usize::from(build == "debug"), "{build}: {}", a.text());
}

/// A number that was read on one line and cut on the next, for which unoptimised code has no instruction: the line is said to have read it, and neither is said to have cut it.
#[test]
fn a_number_that_was_read_on_one_line_and_cut_on_the_next_is_said_at_the_read() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "loadall") else { return };
        // As of the row before.
        if build == "optimised" && a.text().contains("52 is the low byte of a longer value, computed in cuts::made at ") {
            assert_eq!(a.lines_claimed(), [marker_line(CUTS, "MADE")], "{}", a.text());
            continue;
        }
        ends_with(&a, build, &[("2100 was computed from 2 values", Some((CUTS, "MADE")))]);
        // Without optimisation the line of the read is not said: the ignored row below.
        if build == "optimised" { reads_at(&a, build, "LOADALL"); }
        assert!(!a.lines_claimed().contains(&marker_line(CUTS, "LOADPART")), "{build}: {}", a.text());
    }
}

#[test]
#[ignore = "loadall without optimisation: the line of the read is not said, which 0.5.2 names"]
fn a_number_that_was_read_on_one_line_is_said_at_the_read_without_optimisation() {
    let Some(a) = explained(BOTH_CUTS[0].1, "loadall") else { return };
    reads_at(&a, "debug", "LOADALL");
}

/// A number that is found in a text was cut between the formatter and the product.
#[test]
fn a_number_in_a_text_that_was_cut_is_said_at_the_cut_and_followed_whole() {
    cut_to_4_bytes("written", "PACK");
}

/// A byte that one multiplication put four times into a word is that byte, and no part of a longer number. In the unoptimised build the word is a number of its own, which main cuts.
#[test]
fn a_byte_that_was_put_there_four_times_is_no_part_of_a_longer_number() {
    let Some(a) = explained(BOTH_CUTS[1].1, "fourtimes") else { return };
    assert!(has_itself(&a, "42") && !has_itself(&a, "707406378"), "{}", a.text());
}

/// What optimised code multiplies by in place of a division is no number of the program's: 0xcccccccd for a tenth, and 0xaaaaaaaaaaaaaaab for a third that leaves nothing over.
#[test]
fn the_factor_that_stands_for_a_division_is_not_named() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "tenthof") else { return };
        assert_eq!(a.line_said("70 was computed from 700 "), marker_line(CUTS, "TENTHOF"), "{build}: {}", a.text());
        assert!(!a.text().contains("3435973837") && !a.text().contains("-858993459"), "{build}: {}", a.text());
        let Some(a) = explained(program, "apart") else { return };
        assert!(has_itself(&a, "5") && !a.text().contains("12297829382473034411") && !a.text().contains("-6148914691236517205"), "{build}: {}", a.text());
    }
}

/// The last byte of a product of four bytes, whose operands were read whole: the product is what is followed. Optimised, the product stays in a register, and there 700 * 3 looks the same as
/// three times a struct {188, 2} of which the first member is used. So the longer number isn't said, and neither is the line of the product, which made no 52.
#[test]
fn a_byte_of_a_product_of_four_bytes_is_one_of_it() {
    let [(_, debug), (_, optimised)] = BOTH_CUTS;
    let Some(a) = explained(debug, "byte") else { return };
    ends_with(&a, "byte debug", &[("52 is the low byte of 2100", Some((CUTS, "BYTE"))), ("2100 was computed from 2 values", Some((CUTS, "TIMES")))]);
    let Some(a) = explained(optimised, "byte") else { return };
    assert_eq!(a.line_said("52 is the low byte of a longer value at "), marker_line(CUTS, "BYTE"), "{}", a.text());
    assert!(a.text().contains("52 may have been a number of its own in a longer value") && !a.text().contains("was computed from"), "{}", a.text());
}

/// A lower half that was widened with its sign is another number than the half: only the half is said to be one.
#[test]
fn a_half_that_was_widened_with_its_sign_is_the_one_that_is_a_part() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "signed") else { return };
        // Optimised, 8589934585 is one constant in the code, as {-7, 1} would be.
        let a = if build == "optimised" { open(a, "8589934585") } else { a };
        let of = if build == "optimised" { "a longer value" } else { "8589934585" };
        assert!(a.text().contains(&format!("18446744073709551609 was computed from -7, the low 4 bytes of {of}, at ")), "{build}: {}", a.text());
        assert!(!a.text().contains("18446744073709551609 is the low"), "{build}: {}", a.text());
    }
}

/// A word of two numbers that was counted up is not said to be one: its lower half is followed, with the word beside it. A part has no sign.
#[test]
fn a_word_that_was_counted_up_can_be_two_numbers() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "bumped") else { return };
        // A number that a function returned as an `u32` was cut there: the line of its caller did not do it.
        let cut = format!("{CUTS}:{}", marker_line(CUTS, "BUMPED"));
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   5 is ") && l.contains(&cut)) && !a.text().contains("5 was computed"), "{build}: {}", a.text());
        // Without optimisation a step calculates with one number. With it the word can be two, of which the lower was counted up: the line made the 5 of both.
        if build == "debug" {
            assert_eq!(a.line_said("12884901893 was computed from 12884901892 at "), marker_line(CUTS, "BUMP"), "{}", a.text());
        } else {
            let made = format!("{CUTS}:{} on thread ", marker_line(CUTS, "BUMP"));
            assert!(a.text.iter().any(|l| l.starts_with("retrace:   5 is the low 4 bytes of a longer value, computed in cuts::bump at ") && l.contains(&made)) && !a.says_number("12884901893"), "{}", a.text());
        }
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
            // Both numbers of the product are constants there, and nothing says of what is left of them that it is one number.
            // Optimised, of the 747 the 49000700 is not said in one sentence with it: it follows, with its line.
            let said = match (mode, build) { ("top", "optimised") => "747 is bits 16 to 31 of a longer value at ", ("top", _) => "747 is bits 16 to 31 of 49000700 at ", (_, "optimised") => "8 is bits 8 to 31 of a longer value at ", _ => "8 is bits 8 to 31 of 2100 at " };
            assert!(a.text().contains(said), "{mode} {build}: {}", a.text());
        }
    }
}

/// A function took some higher bits of a number that its caller had read whole: the answer goes on from there to the line that made the number.
#[test]
fn a_number_that_a_function_was_given_is_followed_from_where_it_was_read() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "givenhigh") else { return };
        assert_eq!(a.lines_about("133"), [marker_line(CUTS, "GIVENHIGH")], "{build}: {}", a.text());
        assert!(build == "optimised" || a.text().contains("34065 was computed from ") && a.lines_about("34065") == [marker_line(CUTS, "TIMES")], "{build}: {}", a.text());
        // Of 16 bits, and from a text: the optimised build can stop after the cut.
        let Some(a) = explained(program, "givenport") else { return };
        assert_eq!(a.lines_about("133"), [marker_line(CUTS, "PORTHIGH")], "{build}: {}", a.text());
        assert!(a.text().contains("parsed from the text \"34065\"") || build == "optimised", "{build}: {}", a.text());
        // Read through a pointer by the function that cut it: what the load read is the number, and what wrote it is asked.
        let Some(a) = explained(program, "readport") else { return };
        assert_eq!(a.lines_about("133"), [marker_line(CUTS, "PORTREAD")], "{build}: {}", a.text());
        assert!(a.text().contains("133 is bits 8 to 15 of 34065") && a.text().contains("parsed from the text \"34065\""), "{build}: {}", a.text());
        let Some(a) = explained(program, "madeport") else { return };
        assert_eq!(a.lines_about("133"), [marker_line(CUTS, "PORTREAD")], "{build}: {}", a.text());
        assert_eq!(a.line_said("34065 (-31471 as i16) was computed from 2 values at "), marker_line(CUTS, "PORTPUT"), "{build}: {}", a.text());
    }
}

#[test]
#[ignore = "optimised, the sum that made 34065 is not said; the line that took the byte out of it is"]
fn a_number_that_a_function_was_given_is_followed_to_its_sum_in_optimised_code() {
    let Some(a) = explained(retrace_guest::CUTS_O, "givenhigh") else { return };
    assert!(a.text().contains("34065 was computed from ") && a.lines_about("34065") == [marker_line(CUTS, "TIMES")], "{}", a.text());
}

/// `(id >> 32) as u16` in a function that returns it, and `(id >> 32) as u8` that is stored on the same line or on the next, are cut on their own line, though the shift leaves more than that.
#[test]
fn a_part_of_an_upper_half_is_cut_on_the_line_of_its_shift() {
    for (mode, value, marker) in [("shard", "5164", "SHARD"), ("shardput", "44", "SHARDPUT"), ("shardlet", "44", "SHARDLET")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(a.lines_about(value).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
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

/// A mask that clears the lowest bits calculates with all of the number. Where optimised code has another beside it in its register, nothing says that all of that was one: it is named by
/// the bits that the mask left then, with all of the register, and followed to the line that made it as well.
#[test]
fn a_number_whose_lowest_bits_were_cleared_is_followed_whole() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "evened") else { return };
        assert_eq!(a.steps()[..2], steps_in(build, ["computed 4 from 7", "computed 7 from [9, 2]"]), "{build}: {}", a.text());
        // Two functions of one sum are one in the optimised build.
        let lines = a.lines_of_steps();
        let sum = if build == "optimised" && lines.get(1) == Some(&vec![marker_line(CUTS, "BOTHOFPAIR")]) { "BOTHOFPAIR" } else { "LESS" };
        assert_eq!(lines[..2], [[marker_line(CUTS, "EVENED")], [marker_line(CUTS, sum)]], "{build}: {}", a.text());
        assert!(a.text().contains("4 was computed from 7 at "), "{build}: {}", a.text());
        let Some(a) = explained(program, "evenlow") else { return };
        // The optimised build has another number beside the 9 in its register, and the program has no 30064771081. Its answer may end at the 2.
        let said = if build == "debug" { "8 was computed from 9 at " } else { "8 was computed from 2, bits 2 to 31 of a longer value, at " };
        assert!(a.line_said(said) == marker_line(CUTS, "EVENLOW") && !a.text().contains("30064771081"), "{build}: {}", a.text());
        let ends = build == "optimised" && a.text().contains("could not follow it further: 2 may have been a number of its own in a longer value");
        if !ends { assert_eq!(a.line_said("9 was computed from "), marker_line(CUTS, "BOTH"), "{build}: {}", a.text()); }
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
        if build == "optimised" {
            // `n | 1` can be a flag beside a number there, and the shift says of neither that it is one (T5-dr).
            assert!(a.line_said("8 is bits 8 to 31 of a longer value at ") == marker_line(CUTS, "UPPER") && !a.text().contains("2101"), "{build}: {}", a.text());
            continue;
        }
        assert_eq!(a.steps(), steps_in(build, ["part 8", "part 8", "computed 2100 from [700, 3]"]), "{build}: {}", a.text());
        assert_eq!(a.lines_of_steps(), [vec![marker_line(CUTS, "UPPER")], vec![], vec![marker_line(CUTS, "TIMES")]], "{build}: {}", a.text());
        assert!(a.text().contains("8 is bits 8 to 31 of 2101 at ") && a.text().contains("8 is bits 8 to 31 of 2100\n"), "{build}: {}", a.text());
    }
}

/// A cast to half of the number's own width, and back: what it cut is said at its line.
#[test]
fn a_number_that_was_cast_to_half_of_its_width_is_followed_whole() {
    cut("cast", &[("223695 is the low 4 bytes of 12885125583", Some((CUTS, "CAST"))), ("last write: cuts::fill", Some((CUTS, "FILL"))), ("12885125583 was computed[ from 2 values|]", Some((CUTS, "FILL")))]);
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

/// A length of three bytes, the highest first, that is read with the byte before it and masked: it is made of its own three. What the mask took it out of is four bytes
/// that were turned round, and not named. In the optimised build one instruction turned the bytes round and nothing says that they were a number.
#[test]
fn a_number_in_three_bytes_that_were_turned_round_is_made_of_those() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "length") else { return };
        let steps = a.steps();
        assert_eq!((steps.first(), steps.last()), (Some(&"formatted 300".into()), Some(&"computed 300 from 0, 1, 44".into())), "{build}: {}", a.text());
        assert_eq!(steps.len(), if build == "debug" { 3 } else { 2 }, "{build}: {}", a.text());
        assert_eq!(a.text().contains("300 is the low 3 bytes of a longer value at "), build == "debug", "{build}: {}", a.text());
        assert!(!a.says_number("117440812"), "{build}: {}", a.text());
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
/// said to be made of the 0 that the sum starts with. The optimised build adds up a sum over an array that it knows by itself, and of a loop only the line is said: how often it ran
/// went into the sum too. The length of the array went into a mean.
#[test]
fn a_sum_over_an_array_in_the_code_is_made_of_its_numbers() {
    let Some(a) = explained(retrace_guest::CUTS, "cost") else { return };
    assert_eq!((a.steps(), a.lines_of_steps()), (vec!["computed 3900 from 2, 450, 3, 1000".into()], vec![vec![marker_line(CUTS, "COST")]]), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS_O, "cost") else { return };
    assert_eq!(a.steps(), ["constant 3900"], "{}", a.text());
    for (mode, step, line, said) in [("total", "computed 156[ from 30, 41, 85|]", "TOTAL", "156 was computed at "), ("hidden", "computed 156[ from 30, 41, 85|]", "TOTAL", "156 was computed at "),
                                     ("mean", "computed 5[ from 3, 3, 4, 8|]", "MEAN", "5 was computed at ")] {
        // The step of an optimised build has the same words where a text of the code had the numbers.
        for (build, a) in listed(mode, step, line) { assert!(build == "debug" || a.text().contains(said), "{mode} {build}: {}", a.text()); }
    }
}

/// What an instruction adds is in no list, and one that ran four times added 4: a list of the 0 that it was added to was no answer. A list of constants is given only
/// where it is whole, and `constants in the code` is not said either: how often the instruction ran is a number too.
#[test]
fn a_number_that_was_counted_up_has_no_list() {
    for (build, a) in listed("tries", "computed 4", "AGAIN") {
        assert!(a.text().contains("retrace:   4 was computed at "), "{build}: {}", a.text());
        let step = &a.op["origin"]["steps"][0];
        assert_eq!((&step["inputs"], &step["unlisted"]), (&serde_json::json!([]), &serde_json::json!(true)), "{build}: {}", a.op);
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
        let a = open(a, "515");
        assert!(a.text().contains("9 was computed from 3, the low byte of a longer value, an entry of a table in the code of cuts::packed, chosen by 1 ("), "{build}: {}", a.text());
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
        // The optimised build can shift in the same step, and has 5 of the 20 then: its bits from 2 on.
        if build == "optimised" && a.steps() == ["computed 53293 from 10, 5"] {
            assert_eq!(a.line_said("53293 was computed from 2 values at "), marker_line(CUTS, "ONES"), "{}", a.text());
            assert!(a.text.iter().any(|l| l.starts_with("retrace:     5 (2 bytes at ") && l.ends_with("), bits 2 to 15 of a longer value")), "{}", a.text());
            continue;
        }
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
        let said = if build == "debug" || a.text().contains("213 is the low byte of 54741 at ") { "213 is the low byte of 54741 at " } else { "213 is the low byte of a longer value at " };
        assert_eq!(a.line_said(said), marker_line(CUTS, "REPEATED"), "{build}: {}", a.text());
        // As a signed byte 213 is -43.
        assert!(!a.steps().iter().any(|s| s.contains('-')) && !a.says_number("-43"), "{build}: {}", a.text());
    }
}

/// A colour of three numbers, and eight bits from the middle of two of them: they are of the colour, which the program had, and not of as many of its bits as reach up to them.
#[test]
fn bits_across_two_fields_of_a_word_are_said_to_be_of_the_word() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "green") else { return };
        // The lowest four bits of the 100 lie above the upper four of the 50, and the optimised build says so in one step.
        if build == "optimised" && a.text().contains("retrace:   67 was computed from ") {
            assert_eq!(a.steps(), ["computed 67 from 4, 3"], "{build}: {}", a.text());
            assert_eq!(a.line_said("67 was computed from 2 values at "), marker_line(CUTS, "GREEN"), "{build}: {}", a.text());
            for (of, bits) in [("4", "bits 0 to 3 of a longer value"), ("3", "bits 4 to 11 of a longer value")] { assert!(a.text.iter().any(|l| l.starts_with(&format!("retrace:     {of} (")) && l.ends_with(bits)), "{build}: {}", a.text()); }
            continue;
        }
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
    // The assert expected all of it, so the mask is the answer.
    assert_eq!(a.steps(), ["part 72", "constant 72"], "{}", a.text());
    assert_eq!(a.line_said("72 is bits 0 to 6 of 200 (-56 as i8), the value the assert expected, at "), marker_line(CUTS, "BLUE"), "{}", a.text());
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
            if build == "optimised" {
                for wrong in ["25650", "4291322930"] { assert!(!a.says_number(wrong), "{mode} {build}: {wrong}: {}", a.text()); }
            }
            // Where the optimised build has no number to say that 12 or 67 are bits of, it says that they were cut, at their own line.
            let gone = build == "optimised" && !a.text().contains(said);
            if gone && mode != "blue24" {
                let n = if mode == "nib12" { "12" } else { "67" };
                assert_eq!(a.line_said(&format!("could not follow it further: {n} was cut from a longer value at ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
                assert!(mode != "nib12" || !a.says_number("188"), "{mode} {build}: {}", a.text());
                continue;
            }
            let said = if gone && mode == "blue24" { "50 is the low byte of a longer value at " } else { said };
            // The byte that a debug build returns has no line that is proven, and the text says by which one it had been cut.
            let line = if build == "debug" && mode == "mid24" { a.ran_line("67 is bits 4 to 11 of 13132850") } else { a.line_said(said) };
            assert_eq!(line, marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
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
            // Optimised, nothing proves that the number was as long as its register. So it need not be named, but the line that made it or the one that cut it is.
            if build == "optimised" {
                let cut = match mode { "wirehi" => "WIREHI", "wiretwo" => "WIRETWO", "under0" => "LOW8OF", "inwire" => "WIRELEN", "lastle0" => "LASTLE0", "lastbe0" => "LASTBE0", "lastbe" => "LASTBE", _ => "LASTLE" };
                assert!([marker, cut].iter().any(|m| a.lines_claimed().contains(&marker_line(CUTS, m))), "{mode}: {}", a.text());
                // The bytes of 112000000 and of 70000 in the order of the network, in 4 bytes and the lower two of those.
                for turned in ["16559110", "1880162560", "28689"] { assert!(!a.says_number(turned), "{mode}: {turned}: {}", a.text()); }
                continue;
            }
            assert_eq!(a.steps()[0], format!("part {value}"), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{number} was computed from ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
        // The line that took it out is named, by a cast or by a load, whatever lies above the number, a 0 or 255.
        for (mode, said, marker) in [("under0", "208 is the low byte of 720 at ", "LOW8OF"), ("lastle0", "208 is the low byte of 720 at ", "LASTLE0"),
                                     ("lastbe0", "208 is the low byte of 720 at ", "LASTBE0"), ("lastbe", "208 is the low byte of 720 at ", "LASTBE"), ("bluele", "50 is the low byte of 13132850 at ", "BLUELE")] {
            let Some(a) = explained(program, mode) else { return };
            // The four of 720 were asked for above.
            if build == "optimised" && mode != "bluele" { continue; }
            // Two casts, and the one that cut is not proven: the text says by which line the number had been cut.
            if mode == "under0" {
                assert_eq!(a.ran_line("208 is the low byte of 720"), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
                continue;
            }
            // An optimised build has the load of `t[i]`, the last thing that the function does, on the line that ends the function. And there nothing proves the 13132850.
            let (line, at) = (marker_line(CUTS, marker), a.line_said(if build == "optimised" { "50 is the low byte of a longer value at " } else { said }));
            assert!(at == line || build == "optimised" && at == line + 1, "{mode} {build}: {}", a.text());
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
        // Optimised code is said to do both lines in one step where the 55834581873 is not asked for.
        if build == "optimised" && a.text().contains("retrace:   13631489 was computed from ") {
            assert_eq!(a.line_said("13631489 was computed from 55834581868 at "), line("SHIFT12"), "{build}: {}", a.text());
        } else {
            assert_eq!(a.line_said("13631489 is bits 12 to 63 of 55834581873 at "), line("SHIFT12"), "{build}: {}", a.text());
            assert_eq!(a.line_said("55834581873 was computed from 55834581868 at "), line("PLUS5"), "{build}: {}", a.text());
        }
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
            // The -720 is said with its line, or the shift and the product before it are said as one calculation, which has the line of the shift.
            if a.text().contains("4294966576") {
                assert_eq!((a.line_said("253 is "), a.line_said("4294966576 (-720 as i32) was computed from ")), (line("UPPER16"), line("STEP16")), "{}", a.text());
            } else {
                assert_eq!(a.line_said("4294967293 (-3 as i32) was computed from 10 at "), line("UPPER16"), "{}", a.text());
                assert!(a.lines_of_steps()[1].contains(&line("STEP16")) && a.lines_about("253").iter().all(|&l| l == line("UPPER16")), "{} {}", a.op, a.text());
            }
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
            // The optimised build adds two registers and stores a byte, and does the same for a sum of two bytes, where nobody had a 300 or a 456. So it says neither, but the line that cut.
            // It has one function for CLIP8 and for BYTEOF, whose code is the same.
            // Optimised, of `clip8far` the line that stored the byte isn't said; the ignored row below asks for it. No line of a widening is named for it.
            if build == "optimised" && mode == "clip8far" {
                assert!(a.text().contains("could not follow it further: -56 may have been a number of its own in a longer value"), "{mode}: {}", a.text());
                for number in ["300", "456"] { assert!(!a.has_number(number), "{mode}: {number}: {}", a.text()); }
                assert!(!a.lines_of(CUTS).contains(&line("WIDENED")) && !a.text().contains("retrace:     -100"), "{mode}: {}", a.text());
                continue;
            }
            if build == "optimised" && mode.starts_with("clip8") {
                let at = a.line_said("-56 is the low byte of a longer value at ");
                assert!(at == line(put) || put == "CLIP8" && at == line("BYTEOF"), "{mode}: {}", a.text());
                for number in ["300", "456"] { assert!(!a.has_number(number), "{mode}: {number}: {}", a.text()); }
                assert!(!a.lines_of(CUTS).contains(&line("WIDENED")) && !a.text().contains("retrace:     -100"), "{mode}: {}", a.text());
                continue;
            }
            // Optimised, of `clip16` the 100000 is not named, and of `clip1` the answer goes to the 152 that the code has.
            if build == "optimised" && mode == "clip16" {
                assert_eq!(a.line_said("-31072 is the low 2 bytes of a longer value at "), line(put), "{mode}: {}", a.text());
                assert!(!a.has_number("100000"), "{mode}: {}", a.text());
                for of in ["20000", "5"] { assert!(a.text().contains(&format!("retrace:     {of} (")), "{mode}: {of}: {}", a.text()); }
                continue;
            }
            if build == "optimised" && mode == "clip1" {
                assert_eq!(a.line_said("-56 was computed from 152 (-104 as i8) at "), line(put), "{mode}: {}", a.text());
                continue;
            }
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), (format!("part {}", part.0).as_str(), sorted(&format!("computed {} from {}", sum.0, sum.1))), "{mode} {build}: {}", a.text());
            assert!(!a.text().contains("retrace:     -100"), "{mode} {build}: {}", a.text());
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
    // Nothing says of two constants that they were one number each, so what the sum had of them is named, with them.
    assert_eq!((sorted(&a.steps()[0]), a.line_said("5 was computed from 2 values at ")), (sorted("computed 5 from 44, 60"), line("MIDDLE3")), "{}", a.text());
    assert_eq!(a.text().matches("), bits 0 to 5 of a longer value").count(), 2, "{}", a.text());
}

#[test]
#[ignore = "optimised, the line that stored the byte of a sum made on an earlier line is not said"]
fn a_byte_that_was_stored_a_line_after_its_sum_is_said_with_that_line_in_optimised_code() {
    let Some(a) = explained(retrace_guest::CUTS_O, "clip8far") else { return };
    assert_eq!(a.line_said("-56 is the low byte of a longer value at "), marker_line(CUTS, "CLIPPUT"), "{}", a.text());
}

/// What is said to be bits of a number are bits of one that the step had: an optimised build makes -720 and shifts it to its member by one product, and 253 is no part of a number of
/// the program's there, but of 4247781376. The sentence was printed, and is taken back now where the step that it names does not bear it out. 268435448 is no part of 65411.
#[test]
fn a_sentence_that_its_step_does_not_bear_out_is_not_printed() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "ones") else { return };
        assert!(!a.text().contains(" of 65411"), "{build}: {}", a.text());
        let Some((a, stderr)) = explained_with(program, &["upper16"], &[(util::SENTENCES, "1")]) else { return };
        assert!(!a.text().contains("4247781376"), "{build}: {}\n{stderr}", a.text());
        // No sentence is made that the check would have to strike. That the check does speak where one is, the rows of beside_e2e ask (quadmoved).
        assert!(!stderr.contains(util::NOT_BORNE_OUT), "{build}: {}\n{stderr}", a.text());
        if build == "optimised" {
            // Nothing is said after where it stops but how to ask on.
            let text = a.text();
            let Some((_, rest)) = text.split_once("could not follow it further: 253 may have been a number of its own in a longer value") else { panic!("{text}\n{stderr}") };
            assert!(rest.lines().all(|l| l.trim().is_empty() || l.starts_with("retrace:   ask: ")), "{text}\n{stderr}");
        }
    }
}

/// In a debug build the constants are the program's, and all of them are listed: a divisor of 4, which the code shifts by, too; and a number that was calculated with is named
/// whole, whatever a mask left of the result. An optimised build has numbers of the compiler's, and gets the line without them. That they were constants is said only where nothing else can have
/// decided the number: `dotted` is made of the numbers of a text, and where anything else can have, the line stands alone.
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
    for (mode, value, step, words, marker) in [("rotated", "40", " from constants", " from constants in the code", "ROTATED"), ("dotted", "167772423", "", " from numbers in a text of the code", "DOTTED")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value}{step}")], "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed{words} at ")), line(marker), "{mode}: {}", a.text());
    }
    // 225 is 250 less a tenth, which an optimised build has as a product with 3435973837. Characters are no exception.
    for (mode, value, marker) in [("pages", "512", "PAGES"), ("carry", "1", "CARRY"), ("twice", "21", "TWOFOLD"), ("disc", "225", "DISC"), ("mix", "')'", "MIX"), ("sumup8c", "8", "SUMUP8")] {
        let Some(a) = explained(retrace_guest::CUTS_O, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value} from constants")], "optimised {mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed from constants in the code at ")), line(marker), "optimised {mode}: {}", a.text());
    }
    for (mode, value, marker) in [("share", "42", "SHARE"), ("dotted", "167772423", "DOTTED"), ("rest", "88", "LEFTOVER"), ("clear", "52", "CLEAR"), ("split", "42", "SPLIT")] {
        let Some(a) = explained(retrace_guest::CUTS_O, mode) else { return };
        assert_eq!(a.steps(), [format!("computed {value}")], "optimised {mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed at ")), line(marker), "optimised {mode}: {}", a.text());
    }
}

/// 0 less 1 leaves 4294967295 in w0 in every type of up to 4 bytes, and only a `u32` has that number. Of a shorter one that was kept over a system call neither the seven bits that were taken of it after that
/// nor the sum itself is said to be of more than its type has; nor is 255 -1 because an `i64` was made of it.
#[test]
fn a_sum_in_a_short_type_is_not_named_with_what_its_register_has_above_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, cut, whole, sum) in [("heldbits", "HELDBITS", "255", "HELDONE"), ("heldnow", "HELDNOW", "255", "HELDONE"), ("heldself", "HELDSELF", "255", "HELDONE"), ("held16", "HELD16", "65535", "HELDTWO")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains("4294967295") && !a.text().contains("retrace:   -1 "), "{build} {mode}: {}", a.text());
            if build != "debug" { continue; }
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, cut)) && a.text().contains(&format!("127 is bits 0 to 6 of {whole}")), "{mode}: {}", a.text());
            assert_eq!(a.line_said(&format!("{whole} was computed from 2 values at ")), marker_line(CUTS, sum), "{mode}: {}", a.text());
            assert!(!a.text().contains("retrace:   127 was computed"), "{mode}: {}", a.text());
        }
        // Nothing above 66 is a copy of its sign: 10 less 200 leaves 4294967106.
        let nobodys = |a: &Answer| ["4294967106", "(-190 as", "retrace:   -190 "].iter().any(|n| a.text().contains(n));
        for (mode, cut) in [("sixbits", "SIXBITS"), ("sixnow", "SIXNOW"), ("sixself", "SIXSELF"), ("sixselfnow", "SIXSELFNOW")] {
            let Some(a) = explained(program, mode) else { return };
            // The sum made 66, and never the 2 of it.
            assert!(!nobodys(&a) && (build != "debug" || !a.text().contains("retrace:   2 was computed")), "{build} {mode}: {}", a.text());
            if build != "debug" { continue; }
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, cut)) && a.text().contains("2 is bits 0 to 3 of 66"), "{mode}: {}", a.text());
            assert_eq!(a.line_said("66 was computed from 2 values at "), marker_line(CUTS, "HELDONE"), "{mode}: {}", a.text());
        }
        let Some(a) = explained(program, "heldsix") else { return };
        assert!(!nobodys(&a) && (build != "debug" || a.line_said("66 was computed from 2 values at ") == marker_line(CUTS, "HELDONE")), "{build}: {}", a.text());
        let Some(a) = explained(program, "six16") else { return };
        assert!(!nobodys(&a), "{build}: {}", a.text());
        if build == "debug" {
            assert!(!a.text().contains("retrace:   66 was computed") && a.text().contains("66 is the low byte of 65346"), "{}", a.text());
            assert_eq!(a.line_said("65346 was computed from 2 values at "), marker_line(CUTS, "HELDTWO"), "{}", a.text());
        }
        // A true 4294967295, of which the debug build says so.
        let Some(a) = explained(program, "held32") else { return };
        assert!(build != "debug" || a.text().contains("127 is bits 0 to 6 of 4294967295") && a.lines_of(CUTS).contains(&marker_line(CUTS, "HELDFOUR")), "{}", a.text());
        let Some(a) = explained(program, "heldwide") else { return };
        assert!(!a.text().contains("4294967295") && !a.text().contains("retrace:   -1 ") && !a.text().contains("value after: -1 "), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("255 (-1 as i8) was computed from 2 values at "), marker_line(CUTS, "HELDONE"), "{}", a.text()); }
        // And a true -1.
        let Some(a) = explained(program, "heldbelow") else { return };
        assert!(!a.text().contains("retrace:   255 ") && !a.text().contains(" of 255") && !a.text().contains("value after: 255 "), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("-1 was computed from 2 values at "), marker_line(CUTS, "HELDBELOW"), "{}", a.text()); }
    }
}

/// 10 less 200 is 66 in a `u8`, and leaves 4294967106 in its register. A mask on another line that keeps fewer bits than the `u8` has took them out of the 66, also where all of a `u8` is followed
/// after it. The line of the mask is not said to have computed anything of 10 and 200.
#[test]
fn a_mask_after_a_sum_that_wrapped_is_of_the_number_of_its_type() {
    for (mode, cut, sum) in [("sixselfnow", "SIXSELFNOW", "HELDONE"), ("sixwide", "SIXWIDE", "HELDONE"), ("sixlines", "SIXLINES", "SIXLESS")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert!(!a.text().contains("4294967106") && a.lines_claimed().contains(&marker_line(CUTS, cut)) && a.text().contains("2 is bits 0 to 3 of 66"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("66 was computed from 2 values at "), marker_line(CUTS, sum), "{mode}: {}", a.text());
        assert!(!a.text().contains("retrace:   2 was computed"), "{mode}: {}", a.text());
    }
}

/// What a function left in w0 was stored with 4 bytes before a system call, and cut after it. Only the part before the call has the sum, which made a 255 there and left 4294967295; of the 300
/// another line made the 44.
#[test]
fn a_sum_before_a_system_call_is_asked_what_it_made() {
    let made_at = |a: &Answer, value: &str, marker: &str| {
        let at = format!("cuts.rs:{}:", marker_line(CUTS, marker));
        a.text.iter().filter(|line| line.starts_with(&format!("retrace:   {value} was computed"))).all(|line| line.ends_with(&at))
    };
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "heldone") else { return };
        assert!(!a.text().contains("4294967295") && made_at(&a, "255", "HELDONE"), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("255 was computed from "), marker_line(CUTS, "HELDONE"), "{}", a.text()); }
        let Some(a) = explained(program, "heldcut") else { return };
        // Two sums of the same type are one function in the optimised build.
        assert!(made_at(&a, "44", "HELDCUT") && (made_at(&a, "300", "HELDSUM") || build == "optimised" && made_at(&a, "300", "MAKEW")), "{build}: {}", a.text());
        assert!(a.text().contains("44 is the low byte of 300") && a.text().contains("300 was computed from 2 values"), "{build}: {}", a.text());
        // In the debug build that line stored the byte last, and the store alone doesn't show that it cut it: the sentence can have its line or none.
        if build == "debug" {
            let (cut, said) = (marker_line(CUTS, "HELDCUT"), "retrace:   44 is the low byte of 300");
            assert!(a.lines_of(CUTS).contains(&cut) && (a.text.iter().any(|l| l == said) || a.line_said("44 is the low byte of 300 at ") == cut), "{}", a.text());
        }
        // The code has 4669 as a constant, which can as well be a 61 and an 18 side by side (`Word::can_be_two`), so it isn't named. Nor is what the optimised build has together with the 100 beside it.
        let Some(a) = explained(program, "heldread") else { return };
        assert!(a.text().contains("61 may be the low byte of ") && !a.text().contains("429496734269"), "{build}: {}", a.text());
        assert!(build != "debug" || a.text().contains("61 may be the low byte of a longer value, a constant in the code of cuts::main"), "{}", a.text());
        if build == "debug" { constant_at(&a, "main", "HELDFROM"); }
    }
}

/// `self.all as u16` calculates nothing, and main's mask only widens what it returned. A `Serial(u32)` has 4 bytes, whatever its name is, and there main did cut. And a sum of 8 bytes that was kept
/// in 4 and compared as 8: nothing lies above all of a number.
#[test]
fn what_a_function_returned_says_whether_its_caller_cut_it() {
    for (build, program) in BOTH_CUTS {
        let ends = |a: &Answer, said: &str, marker: &str| a.text.iter().any(|l| l.starts_with(said) && l.ends_with(&format!("cuts.rs:{}", marker_line(CUTS, marker))));
        let Some(a) = explained(program, "fieldlow") else { return };
        let a = open(a, "70000");
        assert!(!ends(&a, "retrace:   4464 ", "FIELDMAIN") && !a.text().contains("left was computed in cuts::main"), "{build}: {}", a.text());
        let said = a.text.iter().filter(|l| l.starts_with("retrace:   4464 may be the low 2 bytes of a longer value")).count();
        if build == "debug" {
            assert_eq!(said, 1, "{build}: {}", a.text());
        } else {
            // It may stop at the 4464, but it has the line that stored the 70000 and says why it stops.
            assert!(!a.text().contains("retrace:   4464 was computed") && a.lines_of(CUTS).contains(&(marker_line(CUTS, "FIELDMAIN") - 1)), "{build}: {}", a.text());
            assert!(said == 1 || a.text().contains("4464 may have been a number of its own in a longer value"), "{build}: {}", a.text());
        }
        // T5-cy: the line of `low`, which cut it, or none.
        // Optimised, the answer ends at the 4464, with the line that stored the 70000.
        assert!(a.lines_about("4464").iter().all(|&l| l == marker_line(CUTS, "WRITTENLOW") || build == "optimised" && l == marker_line(CUTS, "FIELDMAIN") - 1), "{build}: {}", a.text());
        let Some(a) = explained(program, "serialcut") else { return };
        let ran = format!("cuts.rs:{} ran", marker_line(CUTS, "SERIALCUT"));
        assert!(ends(&a, "retrace:   44 is the low byte of 300 at ", "SERIALCUT") || build == "debug" && a.text.iter().any(|l| l.starts_with("retrace:   44 is the low byte of 300, cut before or when ") && l.ends_with(&ran)), "{build}: {}", a.text());
        let Some(a) = explained(program, "sizecut") else { return };
        assert_eq!(a.line_said("300 was computed from 2 values at "), line_of("\"sizecut\" =>"), "{build}: {}", a.text());
    }
}

/// `(n % of) as u16` has no instruction for the cast, and the first one that takes the rest away is the caller's, which only widens the `u16`. Its line didn't cut the 70000.
#[test]
fn a_caller_that_widens_a_result_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "slotof") else { return };
        // T5-cy: the line of `slot_of`, which cut it, or none.
        assert!(a.lines_about("4464").iter().all(|&l| l == marker_line(CUTS, "SLOTOF")), "{build}: {}", a.text());
        // main's line wrote it too, so only what the sentence says is asked.
        let cut: Vec<&String> = a.text.iter().filter(|l| l.starts_with("retrace:   4464 is the low 2 bytes of 70000")).collect();
        // Optimised, the 70000 is not named: the byte pair is of a longer value, and the answer stops there.
        if build == "optimised" {
            let longer = a.text.iter().filter(|l| l.starts_with("retrace:   4464 is the low 2 bytes of a longer value")).count();
            assert!(longer >= 1 && a.lines_of(CUTS).contains(&marker_line(CUTS, "SLOTOF")) && a.text().contains("could not follow it further: 4464 may have been"), "{build}: {}", a.text());
            continue;
        }
        assert!(cut.len() == 1 && !cut[0].ends_with(&format!("cuts.rs:{}", marker_line(CUTS, "SLOTMAIN"))) && a.lines_of(CUTS).contains(&marker_line(CUTS, "SLOTOF")), "{build}: {}", a.text());
    }
    // A `u32` is returned, and main cuts it.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "slotcut") else { return };
        // Without optimisation the line of the cut has `ran` after it.
        let at = if build == "debug" { a.ran_line("4464 is the low 2 bytes of 70000") } else { a.line_said("4464 is the low 2 bytes of 70000 at ") };
        assert_eq!(at, marker_line(CUTS, "SLOTCUT"), "{build}: {}", a.text());
    }
}

/// main's `and w0, w0, #0xff` after the call only widens what the function made, and `left was computed in cuts::main` is wrong for that. A function that cuts its parameter has its line.
#[test]
fn a_caller_that_widens_a_result_did_not_compute_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "widened") else { return };
        assert!(!a.text().contains("left was computed in cuts::main"), "{build}: {}", a.text());
        // 0 less 1 in a `u8`: `less_one` made the 255, and main only widens it.
        let made = a.lines_about("255");
        // Two functions of one subtraction are one in the optimised build.
        assert!(!made.is_empty() && made.iter().all(|&l| l == marker_line(CUTS, "LESSBYONE") || build == "optimised" && [marker_line(CUTS, "DEC8"), marker_line(CUTS, "HELDBELOW")].contains(&l)), "{build}: {}", a.text());
        let Some(a) = explained(program, "keepslow") else { return };
        // Two functions of one mask are one in the optimised build.
        let kept = a.lines_about("44");
        assert!(!kept.is_empty() && kept.iter().all(|&l| l == marker_line(CUTS, "KEEPSLOW") || build == "optimised" && l == marker_line(CUTS, "BLUE24")), "{build}: {}", a.text());
    }
    // A `u16` of 700 is returned, and main cuts it.
    let Some(a) = explained(BOTH_CUTS[0].1, "maincuts") else { return };
    assert_eq!(a.ran_line("188 is the low byte of 700"), line_of("\"maincuts\" =>"), "{}", a.text());
}

/// A byte of a number in network order: it is said to be one of the number that the program has, at the line that read it, whichever way the bytes lie in memory. The turned word,
/// 1880162560, is no number of the program's, and the line that made 70000 made no 112.
#[test]
fn a_byte_of_a_number_in_network_order_is_one_of_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "network") else { return };
        // The optimised build has the load at the end of the function.
        let read = marker_line(CUTS, "WIRED") + u64::from(build == "optimised");
        if build == "optimised" && !a.text().contains("112 is the low byte of 70000 at ") {
            // The register may have had more than the 70000, so it is not named, and the chase ends at its line.
            let wired = a.line_said("112 is the low byte of a longer value at ");
            assert!(wired == marker_line(CUTS, "WIRED") || wired == read, "{build}: {}", a.text());
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "KILO")), "{build}: {}", a.text());
            for turned in ["1880162560", "16559110"] { assert!(!a.says_number(turned), "{build}: {turned}: {}", a.text()); }
            // The line that made 70000 made no 112.
            assert!(!a.text().contains("retrace:   112 was computed"), "{build}: {}", a.text());
            let made = format!("{CUTS}:{} on thread ", marker_line(CUTS, "KILO"));
            assert!(a.text.iter().any(|l| l.starts_with("retrace:   112 is the low byte of a longer value, computed in cuts::wire at ") && l.contains(&made)), "{build}: {}", a.text());
        } else {
            assert_eq!(a.steps(), ["part 112", "computed 70000 from 70", "constant 70"], "{build}: {}", a.text());
            assert_eq!(a.line_said("112 is the low byte of 70000 at "), read, "{build}: {}", a.text());
            assert_eq!(a.line_said("70000 was computed from 70 at "), marker_line(CUTS, "KILO"), "{build}: {}", a.text());
        }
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
                                  ("narrow64", "16 was computed in 4 bytes from 3, the low 4 bytes of a longer value, at ", "NARROW643")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        let a = open(a, "4294967299");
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
        // Where the debug build has all of both numbers, the sum is said as long as it is, and the two bytes to be of that.
        let (sum, next) = if build == "debug" { ("70021 was computed from 2 values at ", "70001 was computed from 70000 at ") } else { ("4485 was computed from 2 values at ", "4465 was computed from ") };
        for (mode, start, marker) in [("port2", sum, "PORT2"), ("port1", next, "PORT1"), ("fragment", "4485 was computed from 2 values at ", "PORT2"),
                                        ("pair2", sum, "PORT2"), ("wirelast", "149 was computed from 2 values at ", "WIRELAST"),
                                        ("wirehigh", "3204 was computed from 2 values at ", "WIREHIGH"), ("brighter", "42 was computed from 3 values at ", "RGBWORD"),
                                        ("nexthost", "22 was computed from ", "HOSTWORD"), ("halfif", "50 was computed from 49 at ", "HALFIF1")] {
            let Some(a) = explained(program, mode) else { return };
            // The debug build cuts the port out of the sum only after that, so the sum is said there.
            // The mask is a line of its own there, and left the port as it was, as turning the two bytes round did: `as u16` made 4485 of the sum.
            if (build, mode) == ("debug", "fragment") {
                let cut = a.text.iter().filter_map(|l| l.strip_prefix("retrace:   4485 is ")).collect::<Vec<_>>();
                let &[cut] = cut.as_slice() else { panic!("{}", a.text()) };
                let of = ["bits 0 to 12 of 70021", "the low 2 bytes of 70021"].iter().find_map(|of| cut.strip_prefix(of)).unwrap_or_else(|| panic!("{}", a.text()));
                assert!(of.is_empty() || of.ends_with(&format!(":{}", line("PORT2"))), "{}", a.text());
                assert!(!a.lines_claimed().contains(&line("FRAGMENT")) && a.line_said(sum) == line("PORT2"), "{}", a.text());
                continue;
            }
            let start = match (build, mode) { ("debug", "port2" | "pair2") => "70021 was computed from 2 values at ", ("debug", "port1") => "70001 was computed from 70000 at ", _ => start };
            // Optimised, of these five the line is said and where the answer ends, and not what was put in.
            if build == "optimised" && matches!(mode, "port2" | "port1" | "fragment" | "pair2" | "wirelast") {
                let value = start.split(' ').next().unwrap();
                let place = format!("{CUTS}:{}", line(marker));
                assert!(a.text.iter().any(|l| l.starts_with(&format!("retrace:   {value} is ")) && l.split(" on thread ").next().unwrap().ends_with(&place)), "{mode} {build}: {}", a.text());
                assert!(a.text().contains(&format!("could not follow it further: {value} may have been a number of its own in a longer value")), "{mode} {build}: {}", a.text());
                continue;
            }
            // Without optimisation the sum is all of a word there.
            let start = if (build, mode) == ("debug", "wirelast") { "149 is the low byte of 210000021 at " } else { start };
            assert_eq!(a.line_said(start), line(marker), "{mode} {build}: {}", a.text());
            // What the program put in: a code's own 1 is not asked for.
            let put_in: &[&str] = match mode { "port2" | "fragment" | "pair2" => &["70000", "21"], "port1" => &["70000"], "wirelast" | "wirehigh" => &["70000000", "21"], "brighter" | "nexthost" => &["21"], _ => &[] };
            assert!(put_in.iter().all(|n| a.says_number(n)), "{mode} {build}: {}", a.text());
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
        for byte in [17, 133] { assert!(a.text().contains(&format!("retrace:     {byte} (1 byte at ")), "{build}: {}", a.text()); }
        assert!(!a.text().contains("could not follow"), "{build}: {}", a.text());
    }
}

/// Seven bits of a number are all that twice its lowest byte needs. The line that read the number left out the rest, and not the one that had put it above the 0 of a `Result`.
#[test]
fn a_line_that_only_moved_a_number_cut_nothing_of_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "twicelow") else { return };
        assert!(!a.text().contains("44 is bits 0 to 6 of 300 at "), "{build}: {}", a.text());
        // Optimised, the answer ends at the line, and the 300 that the number came from is not said.
        if build == "optimised" {
            let place = format!("{CUTS}:{}", marker_line(CUTS, "TWICELOW"));
            assert!(a.text.iter().any(|l| l.starts_with("retrace:   93 is the low byte of a longer value, computed in cuts::twice_low at ") && l.split(" on thread ").next().unwrap().ends_with(&place)), "{}", a.text());
            assert!(a.text().contains("could not follow it further: 93 may have been a number of its own in a longer value"), "{}", a.text());
        }
        // Without optimisation nothing cuts the number before it is doubled: the register has 605, and the program calculates with 44.
        assert!(!a.text().contains("605"), "{build}: {}", a.text());
        assert!(build != "debug" || !a.text().contains("computed from 300"), "{}", a.text());
        if build == "debug" { assert_eq!(a.line_said("93 was computed from 44, the low byte of 300, at "), marker_line(CUTS, "TWICELOW"), "{}", a.text()); }
    }
}

/// The same after other operations on a variable that was cut before. Where the program does calculate with the whole number, the longer one is its own and is said.
#[test]
fn what_a_register_has_above_a_cut_variable_is_no_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, never) in [("doublecut", "600"), ("notcut", "4294966995"), ("flipcut", "467"), ("thricecut", "900"), ("wrapcut", "600")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.says_number(never), "{build} {mode}: {}", a.text());
            // The program calculated with 44, so 300 went into no calculation.
            assert!(!a.text().contains("computed from 300") && !a.text().contains("-301"), "{build} {mode}: {}", a.text());
            // Where the multiplication has its input cut by an instruction, it is said, which is the best answer there is.
            if build == "debug" && mode == "wrapcut" { assert_eq!(a.line_said("88 was computed from 44, the low byte of 300, "), marker_line(CUTS, "WRAPCUT"), "{}", a.text()); }
        }
        let Some(a) = explained(program, "shiftwhole") else { return };
        // The 600 is not named there either: the line, and the byte of a longer value.
        if build == "debug" { assert!(a.text().contains("retrace:   88 is the low byte of a longer value, computed in cuts::shift_whole ") && a.lines_of(CUTS).contains(&marker_line(CUTS, "SHIFTWHOLE")) && !a.says_number("600"), "{}", a.text()); }
        // A known limit: `(n << 1) as u8` calculates with all of `n`, so 600 is its own, and without a variable nothing tells `(n as u8) << 1` from it.
        let Some(a) = explained(program, "low600") else { return };
        if build == "debug" { assert!(a.text().contains("retrace:   88 is the low byte of a longer value") && a.lines_of(CUTS).contains(&marker_line(CUTS, "LOW600")) && !a.says_number("600"), "{}", a.text()); }
        let Some(a) = explained(program, "longlet") else { return };
        if build == "debug" { assert!(a.text().contains("retrace:   88 is the low byte of a longer value") && a.lines_of(CUTS).contains(&marker_line(CUTS, "LONGLET")) && !a.says_number("600"), "{}", a.text()); }
    }
}

/// Two variables that were cut, and other operations on them, where optimised code calculates with the uncut registers: none of the numbers that those hold is the program's. The answer
/// still says on which line the value was made.
#[test]
fn an_operation_on_cut_variables_names_no_number_that_nobody_had_and_keeps_its_line() {
    for (build, program) in BOTH_CUTS {
        for (mode, never, marker) in [("shlby", "600", "SHLBY"), ("xortwo", "813", "XORTWO"), ("ortwo", "813", "ORTWO"), ("bictwo", "1027", "BICTWO"), ("eontwo", "-814", "EONTWO"), ("chooseb", "301", "CHOOSEB"),
                                      ("choosenot", "-301", "CHOOSENOT"), ("addtwo", "813", "ADDTWO"), ("multwo", "153900", "MULTWO"), ("sevencut", "2100", "SEVENCUT"), ("bicsame", "1 is the low byte of 513", "BICTWO")] {
            let Some(a) = explained(program, mode) else { return };
            // Without optimisation the -301 is what the instruction made of all of the register: the ignored row below.
            // An address can end in the same digits.
            assert!(build == "debug" && matches!(mode, "shlby" | "choosenot") || if never.contains(' ') { !a.text().contains(never) } else { !a.says_number(never) }, "{build} {mode}: {}", a.text());
            if build == "optimised" || matches!(mode, "shlby" | "choosenot") { assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text()); }
        }
        // A remainder is all of what its step left, and the number that went in stays.
        let Some(a) = explained(program, "rem77") else { return };
        // Optimised, the remainder is said to be of a longer value, and the 300 is not said.
        if build == "debug" { assert!(a.text().contains("parsed from the text \"300\""), "{build}: {}", a.text()); }
        else { assert!(a.text().contains("could not follow it further: 69 was computed from a longer value"), "{build}: {}", a.text()); }
    }
}

#[test]
#[ignore = "names 600 and -301, which the program never had: a short number that was shifted or negated, without optimisation"]
fn an_operation_on_cut_variables_names_no_shifted_or_negated_number_without_optimisation() {
    for (mode, never) in [("shlby", "600"), ("choosenot", "-301")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert!(!a.says_number(never), "{mode}: {}", a.text());
    }
}

/// What a sum was made of doesn't matter for its line (T5-ep): numbers of the code's own are not named, and the line that added them is. 0.5.2 has it too.
#[test]
fn a_sum_of_the_codes_own_numbers_keeps_its_line() {
    for (mode, never, marker) in [("coderun", "70000", "RUNON"), ("codethree", "90000", "THREEOF")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(!a.says_number(never), "{mode}: {}", a.text());
        // Two loops of one sum are one function in the optimised build.
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)) || mode == "coderun" && a.text().contains(&format!("{CUTS}:{}", marker_line(CUTS, "SUMLOOPED"))), "{mode}: {}", a.text());
    }
}

/// A quotient needs all of what was divided, so it is a number of the program's in optimised code too, and a cast kept a byte of it. A quarter of a sum is a shift, which can have had more than the
/// program: whether its number is said is left open, and its line is said.
#[test]
fn a_quotient_that_was_cut_keeps_its_line() {
    for (mode, marker) in [("sharecut", "SHARECUT"), ("tenthcut", "TENTHCUT"), ("quartercut", "QUARTERCUT")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(mode == "quartercut" || a.text().contains("44 is the low byte of 300"), "{mode}: {}", a.text());
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
    }
}

/// One instruction adds the 1 or leaves the byte as it was (`cinc`), and adds it to all of its register: 301 is nobody's, and the line is right.
#[test]
fn a_byte_that_was_counted_up_in_one_branch_keeps_its_line() {
    let Some(a) = explained(BOTH_CUTS[1].1, "nextif") else { return };
    assert!(!a.says_number("301"), "{}", a.text());
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "NEXTIF")), "{}", a.text());
}

/// What picks one of two numbers is a select in optimised code, and its line is said, `near`: released 0.5.2 names the first. 301 is nobody's (T5-ek).
#[test]
fn a_number_that_a_select_picked_in_optimised_code_has_its_line_near() {
    for (mode, said, marker) in [("rest500", "computed in cuts::rest_500 near ", "REST500"), ("nextif", " near ", "NEXTIF")] {
        let Some(a) = as_said(BOTH_CUTS[1].1, mode) else { return };
        let named = format!("{CUTS}:{}", marker_line(CUTS, marker));
        let near = |l: &String| l.contains(said) && l.split(" near ").skip(1).any(|after| after.split([' ', ',']).next().is_some_and(|place| place.trim_end_matches([':', ')']).ends_with(&named)));
        assert!(a.text.iter().any(near), "{mode}: {named}:\n{}", a.text());
        assert!(!a.says_number("301"), "{mode}: {}", a.text());
    }
}

/// A comparison or a select is what made the number in all of these: released 0.5.2 names the line that compares, and optimised code's is said `near` (ds31, T5-ek). `old && member` is a select that
/// takes the zero register. Where a function compares on more than one line, any of them is the function's own.
#[test]
fn what_a_comparison_made_in_optimised_code_has_its_line_near() {
    let modes: [(&str, &[&str]); 10] = [("cmp_equal", &["CMPEQUAL"]), ("cmp_less", &["CMPLESS"]), ("cmp_adult", &["CMPADULT"]), ("cmp_allowed", &["CMPALLOWED"]),
        ("cmp_within", &["CMPLOW", "CMPHIGH", "CMPBOTH"]), ("cmp_grade", &["CMPGRADE80", "CMPGRADE60", "CMPGRADE3"]), ("cmp_bigger", &["CMPIF", "CMPTHEN", "CMPELSE"]), ("cmp_cap", &["CMPCAP"]),
        ("cmp_pair", &["CMPPAIR"]), ("cmp_bytes", &["CMPBYTES"])];
    for (mode, markers) in modes {
        let Some(a) = as_said(BOTH_CUTS[1].1, mode) else { return };
        let lines: Vec<u64> = markers.iter().map(|marker| marker_line(CUTS, marker)).collect();
        let near = |l: &String| l.split(" near ").skip(1).any(|after| after.split([' ', ',']).next().and_then(|place| place.trim_end_matches([':', ')']).rsplit_once(':'))
            .is_some_and(|(file, n)| file.ends_with(CUTS) && n.parse().is_ok_and(|n| lines.contains(&n))));
        assert!(a.text.iter().any(near), "{mode}: {lines:?}:\n{}", a.text());
    }
}

/// Optimised code shifts and adds in one instruction, or multiplies and adds, and leaves out the cut that the program makes between the two: 1800, 90005, 90000 and 99000 are nobody's. The line stays.
/// Nor is the 360 of 200 and 160 said, which the program had: only a byte of it was used.
#[test]
fn a_cut_inside_a_sum_of_one_instruction_leaves_no_number_that_nobody_had() {
    let optimised = BOTH_CUTS[1].1;
    for (mode, never, marker) in [("nibsum", "1800", "NIBSUM"), ("cellof", "90005", "CELLOF"), ("wraptwice", "90000", "WRAPUP"), ("hashon", "99000", "HASHON")] {
        let Some(a) = explained(optimised, mode) else { return };
        assert!(!a.says_number(never), "{mode}: {}", a.text());
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
    }
    for (mode, never, marker) in [("c_nibsum2", "1800", "CNIBSUM"), ("c_cellof2", "90005", "CCELLOF")] {
        let Some(a) = explained(optimised, mode) else { return };
        assert!(!a.says_number(never), "{mode}: {}", a.text());
        assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", marker)), "{mode}: {}", a.text());
    }
    let Some(a) = explained(optimised, "nibwide") else { return };
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "NIBWIDE")), "{}", a.text());
}

/// Optimised code adds in another order than the program, takes a factor out of two products, and makes one `madd` of a loop that wraps in its type: 305, 90300 and 70000 are nobody's, and the line
/// stays. A long number is said only where all of it was used (T5-ei).
#[test]
fn several_calculations_put_together_name_no_number_that_nobody_had() {
    let optimised = BOTH_CUTS[1].1;
    for (mode, never, marker) in [("summixed", "305", "SUMMIXED"), ("sumfactored", "90300", "SUMFACTORED"), ("sumlooped", "70000", "SUMLOOPED")] {
        let Some(a) = explained(optimised, mode) else { return };
        assert!(!a.says_number(never), "{mode}: {}", a.text());
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
    }
    // 300 of 100, 100 and 100 is the program's, and not said either: the line is.
    let Some(a) = explained(optimised, "sumthree") else { return };
    // Two functions of one sum are one there.
    assert!(a.lines_of(CUTS).iter().any(|l| [marker_line(CUTS, "SUMTHREE"), marker_line(CUTS, "SUMMIXED")].contains(l)), "{}", a.text());
}

/// A rotation and two bytes put into one say no longer number, and keep the line that made the value.
#[test]
fn a_rotation_and_a_packed_byte_keep_their_line() {
    for (mode, marker) in [("rotcut", "ROTCUT"), ("packcut", "PACKEDCUT")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
    }
}

/// Where the compiler cuts the variable before it calculates with it, with a mask or a load of its own bytes, the number that went in is the cut one and is said.
#[test]
fn a_cut_variable_that_was_cut_before_the_sum_is_its_input() {
    for (mode, made, file, marker) in [("timesb", "88", CUTS, "TIMESB"), ("plusb", "45", CUTS, "PLUSB"), ("minusb", "43", CUTS, "MINUSB"), ("halfb", "22", CUTS, "HALFB"), ("oneb", "45", CUTS, "ONEB"),
                                       ("sixteenb", "4465", CUTS, "SIXTEENB"), ("fieldb", "88", CUTS, "FIELDB"), ("callb", "88", CUTS, "CALLB"), ("c_plusb", "45", "c/cuts_c.c", "CPLUSB")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        let input = if mode == "sixteenb" { "4464, the low 2 bytes of 70000" } else { "44, the low byte of 300" };
        assert!(a.text().contains(input), "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{made} was computed from ")), marker_line(file, marker), "{mode}: {}", a.text());
    }
}

/// A sum can be too long for its member of a word, or for a byte with a sign. The line that put it there cut it, also where one instruction does both, `bfi`, and the sum made the longer
/// one. Where nothing was cut the sum made the value.
#[test]
fn a_sum_that_is_too_long_for_its_member_was_cut_by_the_line_that_put_it_there() {
    let (line, in_c) = (|marker| marker_line(CUTS, marker), marker_line("c/cuts_c.c", "CBITS"));
    for (build, program) in BOTH_CUTS {
        let debug = build == "debug";
        for (mode, said, at) in [("dayput", if debug { "8 is bits 0 to 4 of 456 at " } else { "could not follow it further: 8 was cut from a longer value at " }, line(if debug { "DAYPUT" } else { "DAYREAD" })), ("tint", if debug { "132 is the low byte of 900, cut before or when " } else { "132 is the low byte of a longer value at " }, line("TINT")),
                                 ("tint", if debug { "900 was computed from 300 at " } else { "132 is the low byte of a longer value, computed in cuts::tinted at " }, line(if debug { "TINTSUM" } else { "TINT" })), ("fits", "16 was computed from 2 values at ", line("SUM6")),
                                 ("c_bits0", "8 is bits 0 to 5 of 456 at ", in_c), ("c_bits0", "456 was computed from 2 values at ", in_c), ("c_bits2", "8 was computed from 2 values at ", in_c),
                                 ("smallb", if debug { "456 was computed from 2 values at " } else { "-56 is the low byte of a longer value at " }, line("SMALL")),
                                 ("smallref", if debug { "456 was computed from 2 values at " } else { "-56 is the low byte of a longer value at " }, line("SMALL"))] {
            let Some(a) = explained(program, mode) else { return };
            // Without optimisation the cut of `tinted` has the line only after `ran`.
            if said.ends_with("cut before or when ") {
                let ran = format!("{CUTS}:{at} ran");
                assert!(a.text.iter().any(|l| l.starts_with(&format!("retrace:   {said}")) && l.ends_with(&ran)), "{mode} {build}: {}", a.text());
            } else if said.contains(", computed in ") {
                let place = format!("{CUTS}:{at}");
                assert!(a.text.iter().any(|l| l.starts_with(&format!("retrace:   {said}")) && l.split(" on thread ").next().unwrap().ends_with(&place)), "{mode} {build}: {}", a.text());
            } else { assert_eq!(a.line_said(said), at, "{mode} {build}: {}", a.text()); }
            if debug && mode.starts_with("small") { assert!(a.text.iter().any(|l| l == "retrace:   -56 is the low byte of 456"), "{}", a.text()); }
            // The sign is that of the byte, which was read with one, and not of what it is the lowest byte of.
            if mode.starts_with("small") {
                assert!(!a.text().contains("retrace:     -100"), "{mode} {build}: {}", a.text());
                if debug { assert!(a.text().contains("retrace:     156 "), "{mode}: {}", a.text()); }
                // A sum of two bytes is the same code there.
                else { for number in ["300", "456"] { assert!(!a.has_number(number), "{mode}: {number}: {}", a.text()); } }
            }
        }
        // Counted up in the register that has another one below it. One instruction of 8 bytes did that, and the two together are no number of the program's: 7 << 32 | 201, or | 70001.
        let Some(a) = explained(program, "hilong") else { return };
        if debug { assert_eq!(a.line_said("7 was computed from 6 at "), line("HIUP"), "{}", a.text()); }
        assert!(!a.text().contains("30064771273"), "{build}: {}", a.text());
        let Some(a) = explained(program, "hilow") else { return };
        assert!(!a.text().contains("30064841073"), "{build}: {}", a.text());
        // Optimised, the two are one constant of the code's, 6 << 32 | 70001, which is no number of the program's either. In the debug build it is 70001, which could be two numbers of 2 bytes.
        assert!(a.text().contains("4465 may be the low 2 bytes of a longer value, a constant in the code of cuts::main") && !a.text().contains("25769873777"), "{build}: {}", a.text());
        if debug { constant_at(&a, "main", "HILOWFROM"); }
        if !debug { assert!(a.lines_claimed().contains(&line("HILOW")), "{}", a.text()); }
        // The debug build has the 456 in a register of its own.
        let Some(a) = explained(program, "dayput") else { return };
        if debug { assert_eq!(a.line_said("456 was computed from 2 values at "), line("DAYSUM"), "{}", a.text()); }
    }
}

#[test]
#[ignore = "optimised, the lines that put a sum into its member are not said for `dayput` and `tint`"]
fn a_sum_that_is_too_long_for_its_member_is_said_with_the_line_of_the_sum_in_optimised_code() {
    let Some(a) = explained(retrace_guest::CUTS_O, "dayput") else { return };
    assert_eq!(a.line_said("8 was computed from 2 values at "), marker_line(CUTS, "DAYPUT"), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTS_O, "tint") else { return };
    assert_eq!(a.line_said("132 was computed from 44, the low byte of 300, at "), marker_line(CUTS, "TINT"), "{}", a.text());
}

/// A member that was made in its place in a word was made there, whatever lies above it, and what took it out made nothing. One that the word had with more bits was cut by what took it
/// out: the word was put together with the whole of it.
#[test]
fn a_member_was_made_where_it_was_put_in_a_word_but_for_one_that_was_too_long() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker) in [("monthin", 4, "PACKEDDAY"), ("monthout", 3, "MONTH"), ("monthnext", 0, "MONTH")] {
            let Some(a) = explained(program, mode) else { return };
            // Optimised code can stop at the line that took the month out, and says that it cut it.
            if mode == "monthin" && build == "optimised" && !a.text().contains("retrace:   4 was computed from ") {
                assert_eq!(a.line_said("could not follow it further: 4 was cut from a longer value at "), marker_line(CUTS, "MONTH"), "{mode} {build}: {}", a.text());
                continue;
            }
            // The debug build has the 8 in a register, and says of which bits of it the 0 is.
            let said = format!("{value} {} ", if a.text().contains("0 is bits 0 to 2 of 8 at ") { "is bits 0 to 2 of 8" } else { "was computed from" });
            assert_eq!(a.line_said(&said), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
}

#[test]
#[ignore = "optimised, the line of the sum that made the next month is not said"]
fn a_month_that_was_counted_up_is_said_with_its_line_in_optimised_code() {
    let Some(a) = explained(BOTH_CUTS[1].1, "monthup") else { return };
    assert_eq!(a.line_said("12 was computed from "), marker_line(CUTS, "NEXTMONTH"), "{}", a.text());
}

/// The 8 of `(7 + 1) << 5` has a bit more than what `(date >> 5) & 7` takes, so the line that packed it made no 0. It was said to have computed the 0, after the right line of the mask.
#[test]
fn a_line_that_packed_a_longer_number_did_not_make_what_a_mask_left_of_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "monthnext") else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "MONTH")), "{build}: {}", a.text());
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   0 ") && l.trim_end_matches(':').ends_with(&format!("{CUTS}:{}", marker_line(CUTS, "PACKEDNEXT")))), "{build}: {}", a.text());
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
            // Optimised, one function takes the low byte for all, `blue24`, and the chase ends at its line.
            if build == "optimised" && !a.text().contains(&format!("{part} is the low byte of {of} at ")) {
                assert_eq!(a.line_said(&format!("{part} is the low byte of a longer value at ")), line("BLUE24"), "{mode} {build}: {}", a.text());
                assert!(!a.lines_of(CUTS).contains(&line(packed)), "{mode} {build}: {}", a.text());
                // And it has no sign: the byte is all that is left of a number that has none.
                assert!(!a.says_number(&(part - 256).to_string()), "{mode} {build}: {}", a.text());
                continue;
            }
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
    for (mode, program) in in_both(["c_triple0", "c_triple2"]) {
        let Some(a) = explained(program, mode) else { return };
        let a = open(a, "4096012588");
        assert_eq!(a.line_said("900 was computed from 300, bits 0 to 11 of a longer value, at "), line("CTRIPLE"), "{mode}: {}", a.text());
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

/// Some bits of a sum that another line took: the sum's line made the longer number, and was said to have made the bits. Code that isn't optimised calculates with whole numbers, also with
/// two constants. Nor did it make what a cast to fewer bytes left of it: 4464 of 70000.
#[test]
fn the_line_of_a_sum_did_not_make_the_bits_that_another_line_took() {
    for (build, program) in BOTH_CUTS {
        for (mode, part, sum, line, marker) in [("modek", 7, 488, "MODEK", "OWNERK"), ("modekfar", 7, 488, "MODEK", "OWNERK"), ("datekfar", 45, 23_415, "MODEK", "YEARK"), ("flagkfar", 35, 291, "MODEK", "FLAGK"), ("signkfar", -19, 237, "MODEK", "SIGNK"),
                                               ("bytefar", 69, 19_088_743, "MAKEW", "BYTEW"), ("octetfar", 35, 19_088_743, "MAKEW", "OCTETW"), ("innerfar", 86, 19_088_743, "MAKEW", "INNERW")] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            assert!(!text.contains(&format!("retrace:   {part} was computed")), "{mode} {build}: {text}");
            // The part is another function's: no line but that one's says anything of it.
            // That the longer value was computed in `mode_k` is true: the 237 was.
            let longer = "retrace:   -19 is the low byte of a longer value, computed in cuts::mode_k at ";
            let made = mode == "signkfar" && text.contains(longer);
            assert!(a.lines_about(&part.to_string()).iter().all(|&l| l == marker_line(CUTS, marker) || made && l == marker_line(CUTS, "MODEK")
                // Two functions of one shift are one in the optimised build.
                || build == "optimised" && mode == "bytefar" && l == marker_line(CUTS, "TINTREAD") || build == "optimised" && mode == "innerfar" && l == marker_line(CUTS, "MID24")), "{mode} {build}: {text}");
            assert!(!made || !a.text.iter().any(|l| l.contains("computed in cuts::mode_k") && !l.starts_with(longer)), "{mode} {build}: {text}");
            if build == "debug" {
                assert_eq!(a.line_said(&format!("{sum} was computed from 2 values at ")), marker_line(CUTS, line), "{mode}: {text}");
                // The sign was put there by a step that is no cut, and the part is said without a line.
                // `inner_w` takes its bits in two steps, which can be said as two sentences.
                let of = if mode == "innerfar" { String::new() } else { format!(" of {sum}") };
                let at = format!("cuts.rs:{}", marker_line(CUTS, marker));
                let tied = a.text.iter().any(|l| l.starts_with(&format!("retrace:   {part} is ")) && l.contains(&of) && l.ends_with(&at));
                assert!(tied || mode == "signkfar" && text.contains("retrace:   -19 is the low byte of 237"), "{mode}: {text}");
                // The store was of the sum, 237: nothing says that its line computed the -19.
                assert!(mode != "signkfar" || text.contains("retrace:     value after: -19") && !a.text.iter().any(|l| l.contains("computed in cuts::mode_k") && !l.starts_with(longer)), "{mode}: {text}");
            }
        }
        // The same with the 448 in the instruction, as a member that is counted up has it.
        let Some(a) = explained(program, "modeki") else { return };
        assert!(!a.text().contains("retrace:   7 was computed"), "{build}: {}", a.text());
        assert!(a.lines_about("7").iter().all(|&l| l == marker_line(CUTS, "OWNERK")), "{build}: {}", a.text());
        if build == "debug" {
            assert_eq!(a.line_said("488 was computed from 40 at "), marker_line(CUTS, "MODEKI"), "{}", a.text());
            let at = format!("cuts.rs:{}", marker_line(CUTS, "OWNERK"));
            assert!(a.text.iter().any(|l| l.starts_with("retrace:   7 is ") && l.contains(" of 488") && l.ends_with(&at)), "{}", a.text());
        }
        let Some(a) = explained(program, "wrapkfar") else { return };
        assert!(!a.text().contains("retrace:   5 was computed") && !a.text().contains("4464 was computed"), "{build}: {}", a.text());
        assert!(a.lines_about("5").iter().all(|&l| l == marker_line(CUTS, "OWNERK")), "{build}: {}", a.text());
        // The caller cuts what this line left, 4669. Where the code isn't optimised that shows, and else it is left open.
        let Some(a) = util::where_more_is_left(|| explained(program, "lowand")) else { return };
        assert!(!a.text().contains("4669"), "{build}: {}", a.text());
        if build == "debug" {
            assert_eq!(a.line_said("61 was computed from 2 values at "), marker_line(CUTS, "LOWAND"), "{}", a.text());
            assert!(a.lines_about("61").iter().all(|&l| l == marker_line(CUTS, "LOWAND")), "{}", a.text());
            let Some(a) = util::where_more_is_left(|| explained(program, "lowandwide")) else { return };
            assert!(!a.text().contains("4669") && a.lines_about("61").iter().all(|&l| l == marker_line(CUTS, "LOWAND")), "{}", a.text());
        }
    }
}

/// A parameter that was put in a struct as a `u16`, and that the next line calculates with whole. A store of 2 bytes by a pointer cut nothing of what the register has.
#[test]
fn a_number_that_was_stored_cut_and_used_whole_is_whole() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "putk") else { return };
        assert!(!a.text().contains("retrace:   4464 was computed"), "{build}: {}", a.text());
        assert!(a.text().contains(&format!("{CUTS}:{}", marker_line(CUTS, "PUTCUT"))), "{build}: {}", a.text());
        if build == "debug" {
            // The cut has no line.
            assert!(a.text.iter().any(|l| l == "retrace:   4464 is the low 2 bytes of 70000"), "{}", a.text());
            assert_eq!(a.line_said("70000 was computed from 70456 at "), marker_line(CUTS, "PUTK"), "{}", a.text());
        }
        // A `u16` that was made longer before, and went in the frame with its own 2 bytes.
        let Some(a) = explained(program, "bywide") else { return };
        assert!(!a.text().contains("retrace:   13392 was computed"), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("210000 was computed from 2 values at "), marker_line(CUTS, "BYWIDE"), "{}", a.text()); }
    }
}

/// `a - b * 3` of two bytes in C is an int, and another line made 56 of the -200. Without optimisation -200 is said. In optimised code the sum can have the line of the mask, which made the 56.
#[test]
fn a_difference_of_two_bytes_in_c_did_not_make_a_byte_of_it() {
    for (built, program) in in_both(["0", "2"]) {
        let Some(a) = explained(program, &format!("c_mix{built}")) else { return };
        let at = format!("c/cuts_c.c:{}:", marker_line("c/cuts_c.c", "CMIX"));
        assert!(a.text().lines().filter(|line| line.contains("retrace:   56 was computed")).all(|line| built != "0" && line.ends_with(&at)), "c_mix{built}: {}", a.text());
        if built == "0" { assert!(a.text().contains("-200") && a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", "CMIXLESS")), "{}", a.text()); }
    }
}

/// What a register had of a number that was cut before the sum, with no instruction for that, is nobody's: 70700 of `n as u16 + 700` with 70000, and 4669 of two bytes, of 4660 and 9.
#[test]
fn a_sum_of_numbers_that_were_cut_before_is_not_said_with_all_that_it_left() {
    for (mode, part, nobodys, marker) in [("lower16", 5164, "70700", "LOWER16"), ("lowboth", 61, "4669", "LOWBOTH"), ("castsum", 5164, "70700", "CASTSUM")] {
        let Some(a) = util::where_more_is_left(|| explained(BOTH_CUTS[0].1, mode)) else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)) && !a.text().contains(nobodys), "{mode}, {part}: {}", a.text());
        assert_eq!(a.line_said(&format!("{part} was computed from ")), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
}

/// 10 less 45 is -35, and the next line keeps its lowest byte, 221, or two, 65501. The register has only ones above those, and the line of the sum made neither.
#[test]
fn ones_above_a_number_that_is_not_below_0_are_no_copies_of_its_sign() {
    for (build, program) in BOTH_CUTS {
        for (mode, kept, cut, sum) in [("ones8", "221 is the low byte", "ONES8CUT", "ONES8"), ("ones8read", "221 is the low byte", "ONES8CUT", "ONES8"), ("ones16", "65501 is the low 2 bytes", "ONES16CUT", "ONES16")] {
            let Some(a) = explained(program, mode) else { return };
            // The debug info of `wrapping_sub` says that it is an `i32`. In optimised code nothing does.
            let all = if build == "debug" { "-35" } else { "4294967261 (-35 as i32)" };
            // Optimised, the -35 is not named: the line of the sum is said, and the answer stops at the bytes.
            if build == "optimised" {
                assert!(a.text().contains(&format!("retrace:   {kept} of a longer value, computed in cuts::")) && a.text().contains(&format!("{CUTS}:{}", marker_line(CUTS, sum))) && !a.text().contains("-35"), "{mode}: {}", a.text());
                continue;
            }
            let line = |said: &str| a.line_said(said);
            assert_eq!([line(&format!("{kept} of {all} at ")), line(&format!("{all} was computed from 2 values at "))], [cut, sum].map(|marker| marker_line(CUTS, marker)), "{build} {mode}: {}", a.text());
        }
    }
}

/// The function made the number in its own type, and what its caller widened it with took only the rest of the register away: 4294967295 for 0 less 1, 65501 for -35 and 4294967245 for 205.
/// Optimised code shows that only for the -35, whose first number was read with 2 bytes and as if it had no sign.
#[test]
fn a_number_in_a_short_type_was_made_by_the_sum_and_not_where_the_caller_widened_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, nobodys, marker) in [("dec8", "255", "4294967295", "DEC8"), ("negsum", "-35", "65501", "NEGSUM"), ("big8", "205", "4294967245", "BIG8")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(nobodys), "{build} {mode}: {}", a.text());
            if build != "debug" && mode != "negsum" {
                assert!(a.text().contains(&format!("{value} may have been a number of its own")) && !a.text().contains(" was computed from "), "{build} {mode}: {}", a.text());
                continue;
            }
            assert_eq!(a.line_said(&format!("{value} was computed from ")), marker_line(CUTS, marker), "{build} {mode}: {}", a.text());
        }
    }
}

/// `(n as u16 + 1) as u8` on two lines, with 70000: the sum made 4465, which is neither the 113 nor the 70001 that its register has.
#[test]
fn a_sum_in_two_bytes_did_not_make_one_byte_of_it() {
    let Some(a) = util::where_more_is_left(|| explained(BOTH_CUTS[0].1, "nextcut")) else { return };
    let text = a.text();
    assert!(!text.contains("70001") && !text.contains("retrace:   113 was computed"), "{text}");
    assert!(a.text().contains("113 may have been a number of its own"), "{text}");
}

/// 3 less 10 in 8 bytes, of which another function keeps 4: 4294967289 is no difference of the two, and which number it is a part of depends on the type.
#[test]
fn the_low_half_of_a_number_below_0_is_a_part_of_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, all, made, never) in [("below64", "18446744073709551609", "BELOW64", "(-7 as "), ("belowi64", "-7", "BELOWI64", "18446744073709551609")] {
            let Some(a) = explained(program, mode) else { return };
            let text = a.text();
            // Optimised code can have made one function of two, so its debug info isn't asked for the sign.
            let (all, never) = if build == "debug" { (all, never) } else { ("18446744073709551609 (-7 as i64)", "retrace:   -7 ") };
            assert!(text.contains(&format!("4294967289 is the low 4 bytes of {all}")) && !text.contains(never), "{build} {mode}: {text}");
            assert!(!text.contains("retrace:   4294967289 was computed"), "{build} {mode}: {text}");
            assert_eq!(a.line_said(&format!("{all} was computed from ")), marker_line(CUTS, made), "{build} {mode}: {text}");
        }
    }
}

/// `x as u8 ^ y as u8` that the caller widens: 821 is what the xor of the two numbers left. The caller's line left the 53 alone, but the function returns a `u8`: it only widened that.
#[test]
fn a_number_that_was_made_bit_by_bit_is_not_said_to_be_the_callers() {
    for (mode, made) in [("xor16", "XOR16"), ("or16", "OR16")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        // With no line, or with that of the function, which cut both of them on it.
        let at = format!("{CUTS}:{}", marker_line(CUTS, made));
        let cut = |l: &&String| l.strip_prefix("retrace:   53 is the low byte of 821").is_some_and(|rest| rest.is_empty() || rest.starts_with(" at ") && rest.ends_with(&at));
        assert_eq!(a.text.iter().filter(cut).count(), 1, "{mode}: {}", a.text());
        assert_eq!(a.line_said("821 was computed from "), marker_line(CUTS, made), "{mode}: {}", a.text());
        assert!(!a.text().contains("retrace:   53 was computed"), "{mode}: {}", a.text());
        // Optimised code doesn't show whether the caller cut the 821 or only widened a 53.
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(a.text().contains("53 may have been a number of its own") && !a.text().contains(" was computed from "), "{mode}: {}", a.text());
    }
    // A function that cuts its parameter has the right line, in both builds.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "xorlow") else { return };
        // Two functions of one mask are one in the optimised build.
        let cut = |marker: &str| a.lines_of(CUTS).contains(&marker_line(CUTS, marker));
        assert!(cut("LOWOF") || build == "optimised" && cut("BLUE24"), "{build}: {}", a.text());
    }
}

/// `n * 4096` is a shift, and made 8589934592. The 0 is its lower half, and that line didn't compute it.
#[test]
fn a_shift_of_a_long_number_did_not_make_its_lower_half() {
    let Some(a) = explained(BOTH_CUTS[0].1, "longshift") else { return };
    let text = a.text();
    assert!(text.contains("0 is the low 4 bytes of 8589934592") && !text.contains("retrace:   0 was computed"), "{text}");
    assert_eq!(a.line_said("8589934592 was computed from "), marker_line(CUTS, "LONGSHIFT"), "{text}");
}

/// `(c >> 16) + 1`, of which another line keeps a byte. The look for an overflow says that the sum has 4 bytes.
#[test]
fn a_sum_of_a_shifted_number_did_not_make_a_byte_of_it() {
    let Some(a) = explained(BOTH_CUTS[0].1, "shiftplus") else { return };
    assert!(a.text().contains("retrace:   65410 was computed from ") && !a.text().contains("retrace:   130 was computed"), "{}", a.text());
}

/// 200 and 100 are 44 in a `u8`, and 300 shows what didn't fit: both numbers that went in were the program's (T5-cr). The caller widens the 44, and cuts it there. The register of a running
/// sum has more than its byte, and is made of whole ones.
#[test]
fn a_sum_that_does_not_fit_in_its_type_is_said_with_what_it_was_made_of() {
    for (build, program) in BOTH_CUTS {
        for (mode, cut, whole, marker) in [("wraps8", "44 is the low byte of 300", "300", "WRAPS8"), ("wraps16", "13392 is the low 2 bytes of 210000", "210000", "WRAPS16")] {
            let Some(a) = explained(program, mode) else { return };
            // Optimised, neither sum is named: the answer says the line and stops at the bytes of it.
            if build == "optimised" {
                let part = cut.split(" of ").next().unwrap();
                assert!(a.text().contains(&format!("retrace:   {part} of a longer value, computed in cuts::")) && a.text().contains(&format!("{CUTS}:{}", marker_line(CUTS, marker))) && !a.says_number(whole), "{mode}: {}", a.text());
                continue;
            }
            assert!(a.text().contains(&format!("retrace:   {cut}")), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said(&format!("{whole} was computed from 2 values at ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
        // -50 can be read with zeros above it, 65486, and 65496 is no number of anybody's.
        let Some(a) = util::where_more_is_left(|| explained(program, "below16")) else { return };
        assert_eq!(a.line_said("-40 was computed from 2 values at "), marker_line(CUTS, "BELOW16"), "{build}: {}", a.text());
        assert!(!a.text().contains("65496"), "{build}: {}", a.text());
        // 10 less 40000 leaves 4294927306, which is no number of a `u16`. -300 is one of an `i32`. Optimised code doesn't show which of the two it was, and the answer stops.
        let Some(a) = util::where_more_is_left(|| explained(program, "under16")) else { return };
        if build == "debug" { assert_eq!(a.line_said("25546 was computed from 2 values at "), marker_line(CUTS, "UNDER16"), "{}", a.text()); }
        else { assert!(a.text().contains("25546 may have been a number of its own") && !a.text().contains(" was computed from "), "{}", a.text()); }
        assert!(!a.text().contains("4294927306"), "{build}: {}", a.text());
        // The same one sum further on, and with a sign: neither the 4294927311 nor the 65501 is one.
        for (mode, part, nobodys, marker) in [("under16more", 25_551, "4294927311", "UNDER16MORE"), ("below16more", -35, "65501", "BELOW16MORE")] {
            let Some(a) = util::where_more_is_left(|| explained(program, mode)) else { return };
            if build == "debug" || mode == "below16more" { assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode} {build}, {part}: {}", a.text()); }
            assert!(!a.text().contains(nobodys), "{mode} {build}: {}", a.text());
        }
        let Some(a) = explained(program, "cutbelow") else { return };
        if build == "debug" { assert!(a.text().lines().any(|line| line.contains("212 is the low byte of ") && line.contains("-300")), "{}", a.text()); }
        // Both numbers were read with 4 bytes, but `a as u8 - b as u8` would be the same code.
        else { assert!(a.text().contains("212 may have been a number of its own") && !a.text().contains(" was computed from "), "{}", a.text()); }
        // A struct of three bytes in one register is no number: 262679 is all of it.
        let Some(a) = util::where_more_is_left(|| explained(program, "third2")) else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "THIRD2")) && !a.text().contains("262679"), "{build}: {}", a.text());
        let Some(a) = explained(program, "check8") else { return };
        // Optimised, the answer stops at the byte, at the line.
        assert!(a.text().contains(&format!("{CUTS}:{}", marker_line(CUTS, "CHECK8"))) && (build == "optimised" || !a.text().contains("may have been")), "{build}: {}", a.text());
    }
}

/// `(a + b) & 0x1fff`: the mask cut the sum, and the sum's line made the longer number. So it does where the number was turned on the way: the value got the line of the sum there.
#[test]
fn a_mask_of_a_sum_made_the_value_and_the_sum_what_was_masked() {
    let line = |marker| marker_line(CUTS, marker);
    for (build, program) in BOTH_CUTS {
        // Optimised, of these three the sum of `parse`'s number is said with what was put in, and not the line of the sum that the mask cut.
        if build == "optimised" {
            for (mode, part, inputs) in [("flagged", 4485, [21, 20_848]), ("flaggedfour", 1677, [21, 9848]), ("flaggedone", 4471, [7, 20_848])] {
                let Some(a) = explained(program, mode) else { return };
                assert_eq!(a.line_said(&format!("{part} was computed from 2 values at ")), line("WITHOUTFLAGS"), "{mode}: {}", a.text());
                for of in inputs { assert!(a.text().contains(&format!("\nretrace:     {of} (2 bytes at ")), "{mode}: {of}: {}", a.text()); }
            }
        }
        if build == "debug" {
            let Some(a) = explained(program, "flagged") else { return };
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part 4485", sorted("computed 20869 from 20848, 21")), "{build}: {}", a.text());
            assert_eq!([a.line_said("4485 is bits 0 to 12 of 20869 at "), a.line_said("20869 was computed from 2 values at ")], [line("WITHOUTFLAGS"), line("FLAGGED")], "{build}: {}", a.text());
        }
        // `parse` makes a number of one digit by no product at all, and a u16 of five by a loop of shifts and sums, of which nothing says in optimised code that it is one number.
        for (mode, part, sum) in [("flagged16", 4485, 20_869), ("flaggedfour", 1677, 9869), ("flaggedone", 4471, 20_855)] {
            // Optimised, the line of the sum is not said of these two; the ignored row below asks.
            if build == "optimised" && mode != "flagged16" { continue; }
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
            // The optimised build may say no more than that it is bits of a longer value, at the line of the mask.
            if build == "optimised" && !a.text().contains(" was computed from 2 values at ") {
                let top = if mode == "wire13" { 12 } else { 10 };
                assert_eq!(a.line_said(&format!("{value} is bits 0 to {top} of a longer value at ")), line(marker), "{mode} {build}: {}", a.text());
                assert!(!a.says_number("2505606156"), "{mode} {build}: {}", a.text());
                continue;
            }
            // The number that was sent is only followed to its sum in the debug build.
            let of_all = "210000021 was computed from 2 values at ";
            if a.text().contains(of_all) { assert_eq!(a.line_said(of_all), line("PRODUCT4"), "{mode} {build}: {}", a.text()); continue; }
            assert_eq!(a.line_said(&format!("{value} was computed from 2 values at ")), line(marker), "{mode} {build}: {}", a.text());
        }
    }
}

#[test]
#[ignore = "optimised, the line of the sum that the mask cut is not said for a number that a loop parsed"]
fn a_mask_of_a_sum_has_the_line_of_the_sum_in_optimised_code() {
    for (mode, sum) in [("flagged", 20_869), ("flaggedfour", 9869), ("flaggedone", 20_855)] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert_eq!(a.line_said(&format!("{sum} was computed from 2 values at ")), marker_line(CUTS, "FLAGGED"), "{mode}: {}", a.text());
    }
}

/// The same of a member that lies above others, whose product optimised code makes of the word shifted down, and of one that is only read: the sum of the word was said to be the program's,
/// 4096012589 for 301.
#[test]
fn a_number_that_was_calculated_in_a_word_is_the_member_alone() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for ((mode, said, marker), program) in in_both([("c_after0", "301 was computed from 300, bits 0 to 11 of a longer value, at ", "CAFTER"), ("c_after2", "301 was computed from 300, bits 0 to 11 of a longer value, at ", "CAFTER"),
                                 ("c_triplec0", "900 was computed from 300, bits 11 to 19 of a longer value, at ", "CTRIPLEC"), ("c_triplec2", "388 was computed from 300, bits 11 to 19 of a longer value, at ", "CTRIPLEC")]) {
        let Some(a) = explained(program, mode) else { return };
        let a = open(a, if mode.starts_with("c_after") { "4096012588" } else { "1294557479" });
        assert_eq!(a.line_said(said), line(marker), "{mode}: {}", a.text());
        assert!(!a.text().contains("4096012589") && !a.text().contains("computed from 4096012588"), "{mode}: {}", a.text());
    }
}

/// What cleared the bits above a struct in its register took nothing out of its members: `and x0, x0, #0xffffffffffff` before a call was said to have taken the upper byte.
#[test]
fn a_mask_above_a_struct_took_no_byte_of_a_member() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, program) in in_both(["c_passes0"]) {
        let Some(a) = explained(program, mode) else { return };
        // Both are true of the 35: the shift left the upper bits of 9029, and the function gives back a byte of them.
        let part = if a.text().contains("35 is bits 8 to 15 of 9029 at ") { "35 is bits 8 to 15 of 9029 at " } else { "35 is bits 8 to 31 of 9029 at " };
        assert_eq!([a.line_said(part), a.line_said("9029 was computed from 2 values at ")], [line("CUPPER"), line("CWITH")], "{mode}: {}", a.text());
        assert!(!a.lines_of("c/cuts_c.c").contains(&line("CPASSES")), "{mode}: {}", a.text());
    }
    for (mode, program) in in_both(["c_passes2"]) {
        let Some(a) = explained(program, mode) else { return };
        assert!(!a.lines_of("c/cuts_c.c").contains(&line("CPASSES")), "{mode}: {}", a.text());
    }
}

#[test]
#[ignore = "c_passes2: the line that took the 35 out of the 9029 is not said, which 0.5.2 names"]
fn a_mask_above_a_struct_is_not_said_for_a_byte_of_a_member_in_optimised_c() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, program) in in_both(["c_passes2"]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!([a.line_said("35 is bits 8 to 31 of 9029 at "), a.line_said("9029 was computed from 2 values at ")], [line("CUPPER"), line("CWITH")], "{mode}: {}", a.text());
    }
}

/// The step that took a part out is one that the part came by. Another line can have read the same bits before it, for another number.
#[test]
fn a_line_that_the_value_did_not_come_by_did_not_take_it_out() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, program) in in_both(["c_passboth0"]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!([a.line_said("35 is bits 8 to 31 of 9029 at "), a.line_said("9029 was computed from 2 values at ")], [line("CTAKE"), line("CWITH")], "{mode}: {}", a.text());
        for never in ["CREST", "CPASSBOTH"] { assert!(!a.lines_of("c/cuts_c.c").contains(&line(never)), "{mode}: {never}: {}", a.text()); }
    }
    // Optimised, the line that took the 35 is not said, and neither is one that it did not come by.
    for (mode, program) in in_both(["c_passboth2"]) {
        let Some(a) = explained(program, mode) else { return };
        for never in ["CREST", "CPASSBOTH"] { assert!(!a.lines_of("c/cuts_c.c").contains(&line(never)), "{mode}: {never}: {}", a.text()); }
    }
    // The cast is no packing, though the bit above its 44 is a 0 in 1068 and a 1 in the word. One instruction does both where the code is optimised.
    let Some(a) = explained(retrace_guest::CUTS, "packkind") else { return };
    let cut = a.ran_line("44 is the low byte of 1068");
    assert!(["PACKCUT", "PACKWIDE"].map(|m| marker_line(CUTS, m)).contains(&cut), "{cut}: {}", a.text());
}

#[test]
#[ignore = "c_passboth2: the line that took the 35 out of the 9029 is not said"]
fn a_line_that_the_value_came_by_is_said_in_optimised_c() {
    let line = |marker| marker_line("c/cuts_c.c", marker);
    for (mode, program) in in_both(["c_passboth2"]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!([a.line_said("35 is bits 8 to 31 of 9029 at "), a.line_said("9029 was computed from 2 values at ")], [line("CTAKE"), line("CWITH")], "{mode}: {}", a.text());
    }
}

/// A member that begins above another one is multiplied with all that lies above it, and one of 24 bits, which no type has, is counted up in its word: no number is said that only the register had.
#[test]
fn a_calculation_with_a_member_in_its_word_is_said_of_the_member() {
    for (mode, n, by, marker) in [("c_midtimes", "1904", "300", "CMIDTIMES"), ("c_midread", "1904", "300", "CMIDREAD"), ("c_bigread", "1904", "300", "CBIGREAD"), ("c_next24", "301", "300", "CNEXT24")] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            let text = a.text();
            for never in ["5054764", "101095280", "1579820", "1295768464", "117440813", "4096012588", "315873136"] { assert!(!text.contains(never), "{mode}{built}: {never}: {text}"); }
            assert!(text.contains(&format!("retrace:   {n} ")) && text.contains(&format!(" {by}")), "{mode}{built}: {text}");
            assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", marker)), "{mode}{built}: {text}");
        }
    }
}

/// Whether the answer has `n` as a number of its own, and not as the word that some bits are of.
fn has_itself(a: &Answer, n: &str) -> bool {
    [format!("computed from {n}"), format!("  {n} ("), format!(" {n} was computed"), format!("  {n} is ")].iter().any(|said| a.text().contains(said))
}

/// What a register kept over a call was calculated with all of a word, for the few bits of it that are used: 900 is 3 times 300, and nobody had the product of the word that the 300 is in, nor
/// what a shift left of that. Of a member that an instruction took out the product is a number.
#[test]
fn a_register_that_was_kept_over_a_call_had_more_than_the_member() {
    let line = |marker: &str| marker_line("c/cuts_c.c", marker);
    for (mode, never) in [("c_usedmid", ["12288901", "12288900", "4096300"]), ("c_usedbig", ["3698103173", "3698103172", "4096012588"]), ("c_usedseg", ["3698103173", "3698103172", "4096012588"])] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            for n in never { assert!(!has_itself(&a, n), "{mode}{built}: {n}: {}", a.text()); }
            for n in ["901", "900"] { assert!(has_itself(&a, n), "{mode}{built}: {n}: {}", a.text()); }
            // The register that `puts` saved can have had more of the product than the 12 bits that are used, and no step after the call says so: the answer ends there.
            let ends = built == "2" && (mode != "c_usedseg" || a.text().contains("900 may have been a number of its own in a longer value"));
            if ends { assert!(a.text().contains("900 may have been a number of its own in a longer value"), "{mode}{built}: {}", a.text()); }
            let marker = mode.to_uppercase().replace('_', "");
            for marker in [marker.clone(), marker + "MUL"].iter().take(if ends { 1 } else { 2 }) { assert!(a.lines_of("c/cuts_c.c").contains(&line(marker)), "{mode}{built}: {marker}: {}", a.text()); }
        }
    }
    for (mode, program) in in_both(["c_takenkept0", "c_takenkept2"]) {
        let Some(a) = explained(program, mode) else { return };
        // Optimised, one line adds the 1 and takes the bits out, and can be said as one calculation.
        let taken = if mode == "c_takenkept2" && a.text().contains("retrace:   5 was computed from 900 at ") { "5 was computed from 900 at " } else { "5 is bits 0 to 3 of 901 at " };
        assert_eq!([a.line_said(taken), a.line_said("900 was computed from 2 values at ")], [line("CTAKENKEPT"), line("CTAKENKEPTMUL")], "{mode}: {}", a.text());
    }
}

/// A word whose members are counted up in it, or that two stores wrote, or whose members are multiplied with each other: neither the word nor what the code made of all of it is a number of
/// the program's. The first three were put back into the struct, and the member can be said to lie in that.
#[test]
fn a_word_of_members_is_no_number_whatever_the_code_does_with_it() {
    for (mode, n, word, made, kept) in [("c_belowadd", "305", "76807", "78087", true), ("c_hiadd", "6", "327980", "393516", true), ("c_hisub", "2", "327980", "131372", true),
                                        ("c_twostores", "900", "327980", "983940", false), ("c_twomem", "525", "65540807", "28674100", false)] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            assert!(a.text().contains(n) && !has_itself(&a, word) && !if kept { has_itself(&a, made) } else { a.text().contains(made) }, "{mode}{built}: {}", a.text());
        }
    }
}

/// A number that was shifted up whole is one, unlike a member with its neighbour (`c_upkept`): 704 is of 4800, which is 300 << 4, and 707 of 4803. A member that lies above one of 0 in its
/// register was shifted up as well, and what the register has is no number: 300 in {0, 300} of two u16, 3 in {0, 3} of two u8, and both in {0, 300} and {44, 300} of 12 and 20 bits.
#[test]
fn a_number_that_was_shifted_up_is_said_with_its_lowest_bits() {
    for (mode, n, of) in [("c_upword", "704 ", " 4800"), ("c_upthree", "707 ", " 4803")] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            // Optimised code can set the 3 with an `orr`, as it puts a struct together, and then the longer number is left out.
            if (mode, built) == ("c_upthree", "2") { assert!(a.text().contains(n) && !a.text().contains("of 4800"), "{}", a.text()); continue; }
            // It shifts only the 8 bits that are used, so there is no 4800.
            if (mode, built) == ("c_upword", "2") {
                assert!(["300", "a longer value"].iter().any(|of| a.text().contains(&format!("704 was computed from 44, the low byte of {of}, at "))), "{}", a.text());
                continue;
            }
            // The mask on the next line keeps 12 bits, and nothing says that the 4800 was a number before it.
            let left_out = (mode, built) == ("c_upword", "0") && a.text().contains("704 is bits 0 to 11 of a longer value");
            assert!(a.text().contains(n) && (a.text().contains(of) || left_out), "{mode}{built}: {}", a.text());
        }
    }
    for ((mode, n, never), program) in in_both([("c_pairhigh2", "300", "19660800"), ("c_bytehigh2", "3", "768"), ("c_bitshigh2", "300", "1228800"), ("c_bitsboth2", "300", "1228844"), ("c_bitslow2", "44", "1228844")]) {
        let Some(a) = explained(program, mode) else { return };
        assert!(a.text().contains(n) && !a.text().contains(never), "{mode}: {}", a.text());
    }
}

/// Bits from the middle of a product, and a shift by a register: optimised code calculates with all of a word for them, and what it made then is no number of the program's. Where a member
/// was taken out first, or the words were numbers, the product is said.
#[test]
fn some_bits_of_what_was_calculated_with_all_of_a_word_are_not_said_of_that() {
    let line = |marker: &str| marker_line("c/cuts_c.c", marker);
    for (mode, n, never) in [("c_hashmid", "238", ["315873136", "4096012588"]), ("c_hashcast", "238", ["315873136", "4096012588"]), ("c_hashkept", "238", ["315873136", "4096012588"]), ("c_held", "238", ["315873136", "4096012588"]),
                             ("c_shiftreg", "1200", ["3499148464", "4096012588"])] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            assert!(!a.text().contains(never[0]) && !has_itself(&a, never[1]), "{mode}{built}: {}", a.text());
            // After a call no line is known that took the bits out, and the answer ends there.
            if (mode, built) == ("c_hashkept", "2") { assert!(a.text().contains("238 may have been a number of its own in a longer value"), "{}", a.text()); continue; }
            if (mode, built) == ("c_held", "2") { continue; }
            assert!(has_itself(&a, n) && a.text().contains("retrace:     300 ("), "{mode}{built}: {}", a.text());
            // Where the product isn't named, the step that took the bits out made the value.
            let made = mode.to_uppercase().replace('_', "") + if mode == "c_shiftreg" || built == "2" { "" } else { "MUL" };
            assert!(a.lines_of("c/cuts_c.c").contains(&line(&made)), "{mode}{built}: {}", a.text());
        }
    }
    for (mode, said, product) in [("c_hashword", "238 is bits 3 to 10 of 6000 at ", "6000"), ("c_takenmid", "1 is bits 2 to 5 of 900 at ", "900"), ("c_takenlow", "4 is bits 0 to 3 of 900 at ", "900")] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            let marker = mode.to_uppercase().replace('_', "");
            // Of `c_hashword2` the line of the product is not said, and is asked in the ignored row below. The line of what took its bits is.
            if (mode, built) == ("c_hashword", "2") { assert_eq!(a.line_said("238 was computed from 2 values at "), line(&marker), "{}", a.text()); continue; }
            // Bits from the bottom of what a mask left at the bottom: the product isn't named.
            if (mode, built) == ("c_takenlow", "2") { assert_eq!(a.line_said("4 was computed from 2 values at "), line(&marker), "{}", a.text()); continue; }
            // Without optimisation the shift is a step of its own.
            let said = match mode { _ if built == "2" => said, "c_hashword" => "750 is bits 3 to 31 of 6000 at ", "c_takenmid" => "225 is bits 2 to 31 of 900 at ", _ => said };
            assert_eq!([a.line_said(said), a.line_said(&format!("{product} was computed from 2 values at "))], [line(&marker), line(&(marker.clone() + "MUL"))], "{mode}{built}: {}", a.text());
        }
    }
}

#[test]
#[ignore = "c_hashword2: the line of the product is not said"]
fn some_bits_of_a_product_have_the_line_of_the_product_in_optimised_c() {
    let line = |marker: &str| marker_line("c/cuts_c.c", marker);
    for (mode, program) in in_both(["c_hashword2"]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!([a.line_said("238 is bits 3 to 10 of 6000 at "), a.line_said("6000 was computed from 2 values at ")], [line("CHASHWORD"), line("CHASHWORDMUL")], "{mode}: {}", a.text());
    }
}

/// C has nothing that shows in how many bits a sum was made, and 300 fits in the 12 that a mask on the next line keeps, as 100 does in the byte of a cast there. The first line made 4800 and 400, and
/// neither 704 nor 144.
#[test]
fn a_line_did_not_make_what_the_next_one_took_of_its_number() {
    for ((mode, n, made), program) in in_both([("c_upword0", "704", "CUPWORDUP"), ("c_quadbyte0", "144", "CQUAD")]) {
        let Some(a) = explained(program, mode) else { return };
        assert!(a.text().contains(&format!("retrace:   {n} is ")) && !a.text().contains(&format!("retrace:   {n} was computed")), "{mode}: {}", a.text());
        // "computed in _c_upword0 at" that line is said of the longer value, and has a thread after it.
        let at = format!("c/cuts_c.c:{}", marker_line("c/cuts_c.c", made));
        assert!(!a.text.iter().any(|l| l.starts_with(&format!("retrace:   {n} ")) && l.trim_end_matches(':').ends_with(&at)), "{mode}: {}", a.text());
    }
}

/// What a register had of a word that code calculated with, turned over or shifted as a whole is no number either, whatever saved the register over a call, and it is not said to be what the
/// value is a part of, what it was computed from or what the index of a table is a part of. `t & 0xfff` of `s->id ^ k`, `s->id << 4` and `s->id * n`, and a mask of the bits in the middle.
#[test]
fn a_register_that_a_call_saved_is_no_number_of_the_programs() {
    for (mode, n, never) in [("c_eorkept", "297", "4096012585"), ("c_upkept", "704", "1111691968"), ("c_shiftkept", "12", "5054764"), ("c_maskmid", "1904", "315873136"),
                             ("c_eorheld", "297", "4096012585"), ("c_upheld", "704", "1111691968"), ("c_lowkept", "1904", "315873136"), ("c_tablekept", "4321", "315873136")] {
        for (built, program) in in_both(["0", "2"]) {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            // Nothing is followed over a system call that saves no register.
            let held = built == "2" && mode.ends_with("held");
            assert!(a.text().contains(if held { "the value came from before the last system call" } else { n }) && !a.text().contains(never), "{mode}{built}: {}", a.text());
            // The stop is there because the longer number is not to be said.
            if (mode, built) == ("c_lowkept", "2") { assert!(a.text().contains("1904 may have been a number of its own in a longer value"), "{}", a.text()); }
            // Three bits of it chose the entry of a table. Without optimisation the whole product was in memory.
            if mode == "c_tablekept" { assert!(a.text().contains(if built == "0" { "chosen by 6, bits 3 to 5 of 6000" } else { "chosen by 6" }), "{mode}{built}: {}", a.text()); }
        }
    }
}

/// A cast to 16 or to 8 bits of what optimised code calculated with all of a struct took them out of no number of the program's. That word is not named, and the member is.
#[test]
fn a_cast_of_what_was_calculated_with_all_of_a_struct_does_not_name_that() {
    let line = |marker: &str| marker_line("c/cuts_c.c", marker);
    for (mode, n, member, never) in [("c_halfmul", "900", "300", ["3698066308", "4096000300"]), ("c_half3", "900", "300", ["3698066308", "4096000300"]), ("c_halfsum", "309", "300", ["4259840309", "4096000300"]),
                                     ("c_kind3", "150", "50", ["768002454", "256000818"])] {
        for (built, program) in [("0", retrace_guest::CUTS), ("2", retrace_guest::CUTS), ("0", retrace_guest::CUTS_O), ("2", retrace_guest::CUTS_O)] {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            assert!(!a.text().contains(never[0]) && !has_itself(&a, never[1]), "{mode}{built}: {}", a.text());
            // Optimised, the chase ends at the line that calculated it: the member that went into it is not said.
            let ends = built == "2" && a.text().contains(&format!("{n} may have been a number of its own in a longer value"));
            assert!(has_itself(&a, n) && (has_itself(&a, member) || a.text().contains(&format!("{n} was computed from the byte {member} at ")) || ends), "{mode}{built}: {}", a.text());
            // The row was written against the words with the member in them: not said in any form.
            if (mode, built) == ("c_halfmul", "2") { for word in ["3698066308", "4096000300"] { assert!(!a.says_number(word) && !a.op.to_string().contains(word), "{mode}{built}: {word}: {}", a.text()); } }
            assert!(a.lines_of("c/cuts_c.c").contains(&line(&mode.to_uppercase().replace('_', ""))), "{mode}{built}: {}", a.text());
        }
    }
    // Two numbers of their own that were put into one register are none together.
    for ((mode, never), program) in in_both([("c_pairlow2", "327980"), ("c_bytelow2", "768")]) {
        let Some(a) = explained(program, mode) else { return };
        assert!((mode == "c_bytelow2" || a.says_number("300")) && !a.says_number(never), "{mode}: {}", a.text());
    }
    // Of a member that an instruction took out the product is a number, and the cast is one of that.
    for (mode, program) in in_both(["c_takencast0", "c_takencast2"]) {
        let Some(a) = explained(program, mode) else { return };
        assert_eq!([a.line_said("132 is the low byte of 900 at "), a.line_said("900 was computed from 2 values at ")], [line("CTAKENCAST"), line("CTAKENCASTMUL")], "{mode}: {}", a.text());
    }
}

/// The sum of two members of a word goes back into the one that lay in that place, and not into the wider one. That one was a number of its own, and with it 1295768464 would be taken
/// for the sum, which only the register had. This holds the answer. That the place decides, and not the width, is held by the unit test of `goes_back`: with the wider one this stays green.
#[test]
fn a_sum_of_two_members_goes_back_into_the_place_of_one() {
    for (_, program) in BOTH_CUTS {
        for mode in ["c_widesum0", "c_widesum2"] {
            let Some(a) = explained(program, mode) else { return };
            let a = open(a, "1294188644");
            let text = a.text();
            // 60 * 5 + 100 is 400, and the member has its low byte.
            let sum = if text.contains("retrace:   400 was computed from ") {
                // The sentence can have no line. The sum's own, which is asked for below, is the same one.
                if text.contains("144 is the low byte of 400 at ") { assert_eq!(a.line_said("144 is the low byte of 400 at "), marker_line("c/cuts_c.c", "CWIDESUM"), "{mode}: {text}"); }
                assert!(text.contains("retrace:   144 is the low byte of 400"), "{mode}: {text}");
                "400"
            } else { "144" };
            assert_eq!(a.line_said(&format!("{sum} was computed from 2 values at ")), marker_line("c/cuts_c.c", "CWIDESUM"), "{mode}: {text}");
            for (of, parts) in [("60", ["bits 12 to 19"; 2]), ("100", ["the low byte", "bits 0 to 11"])] {
                assert!(text.lines().any(|l| l.starts_with(&format!("retrace:     {of} (")) && parts.iter().any(|part| l.ends_with(&format!("), {part} of a longer value")))), "{mode}: {of}: {text}");
            }
            // The last of them is the word shifted down to the member, with the member above it: 1234 and 144.
            for never in ["1579820", "1295768464", "316048"] { assert!(!text.contains(never), "{mode}: {never}: {text}"); }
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
            // Where nothing else had been loaded with it, the line that took the half says what it is of.
            let whole = match mode { "seekposfar" => "28", "seeknegfar" => if build == "debug" { "-12" } else { "18446744073709551604 (-12 as i64)" }, _ => continue };
            let place = format!("cuts.rs:{}", marker_line(CUTS, "SEEKSPLIT"));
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
            let took = marker_line(CUTS, if mode == "putfour" { "LOWFOUR" } else { "LOWEIGHT" });
            assert!(a.bare(part, (CUTS, took)) > 0, "{mode} {build}: {text}");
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
            // The optimised build may have had more than the 240 in the register: it names the line of `darker`, and not the 250, which is a real input that is gone.
            // Forbidden: -6 and the register with the 255s, which this row is about, and 240 as a signed byte.
            if (mode, build) == ("darker", "optimised") && !a.text().contains("240 was computed from 250") {
                let made = format!("{CUTS}:{} on thread ", marker_line(CUTS, marker));
                assert!(a.text.iter().any(|l| l.starts_with("retrace:   240 is the low byte of a longer value, computed in cuts::darker at ") && l.contains(&made)), "{mode} {build}: {}", a.text());
                for wrong in ["-6", "-16", "4294967290", "4294967280"] { assert!(!a.says_number(wrong), "{mode} {build}: {wrong}: {}", a.text()); }
                continue;
            }
            assert_eq!(a.steps()[0], format!("computed {n} from 250"), "{mode} {build}: {}", a.text());
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode} {build}: {}", a.text());
            assert!(!a.text().contains("4294967290") && !a.text().contains("-6 as i32"), "{mode} {build}: {}", a.text());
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

/// Between `to_be` and `from_be` a number lies the other way round in memory. That word is no number of the program's, neither in the text nor in the JSON, and what turned it for memory neither cut the byte nor made it. The JSON has its line only among
/// `lines`, those that the number went through.
#[test]
fn a_number_as_it_lies_turned_round_in_memory_is_not_named() {
    for (build, program) in BOTH_CUTS {
        for (mode, byte, cut) in [("turnhigh", "12", "TURNHIGH"), ("turnlow", "149", "TURNLOW")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.says_number(byte), "{mode} {build}: {}", a.text());
            for turned in ["2505606156", "-1789361140"] { assert!(!a.says_number(turned) && !a.op.to_string().contains(turned), "{mode} {build}: {}\n{}", a.text(), a.op); }
            assert!(!a.lines_claimed().contains(&marker_line(CUTS, "TURNPUT")), "{mode} {build}: {}\n{}", a.text(), a.op);
            // Where a line is said for the cut of the first byte, it is that of the shift; the last byte is not said to be another part.
            let said = a.text.iter().filter(|l| l.starts_with(&format!("retrace:   {byte} is ")) && l.contains(&format!("{CUTS}:")) && !l.contains(", computed in ") && !l.contains(", cut before or when "));
            for l in said { assert!(l.contains(&format!("{CUTS}:{}", marker_line(CUTS, cut))), "{mode} {build}: {}", a.text()); }
            assert!(!a.text.iter().any(|l| l.starts_with("retrace:   12 is the low byte of ")), "{mode} {build}: {}", a.text());
        }
    }
}

/// `n << 16 >> 24` on one line: the step that moved the number up took nothing out of it, and the next one of the same line did. That line is said, also where the number was only read.
#[test]
fn a_number_that_was_shifted_up_and_down_was_cut_on_that_line() {
    for (mode, value, marker) in [("readup", "17", "READUP"), ("readsigned", "279", "READSIGNED")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert!(a.lines_about(value).contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
        assert!(a.says_number("4464") && !a.says_number("292552704"), "{mode}: {}", a.text());
    }
}

/// What turned a number back to its own order made nothing, also where fewer of its bytes are followed than it has. `as u16` on the same line cut it: optimised, the line is asked for with others of
/// its kind, and for the debug build `a_cast_of_a_number_that_was_turned_back_has_its_line_in_unoptimised_code` waits for it.
#[test]
fn the_lower_half_of_a_number_that_was_turned_back_was_made_by_its_sum() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "wirelow") else { return };
        // Optimised, one instruction turned the number and cut it: the line is said, and what it was cut from is left open.
        if build == "optimised" && a.text().contains("retrace:   22677 is the low 2 bytes of a longer value") {
            assert!(a.lines_claimed().contains(&marker_line(CUTS, "WIRELOW")) && !a.text().contains("was computed from"), "{}", a.text());
            continue;
        }
        assert!(a.text().contains("retrace:   22677 is the low 2 bytes of 210000021"), "{build}: {}", a.text());
        // The line of the cut or, where the product is not said by itself, that of the product. No other one, such as main's.
        let whole = a.text().contains("retrace:   210000021 was computed from ");
        let right = [marker_line(CUTS, "WIRELOW"), marker_line(CUTS, "PRODUCT4")];
        assert!(a.lines_about("22677").iter().all(|l| right[..if whole { 1 } else { 2 }].contains(l)), "{build}: {}", a.text());
        let said = if a.text().contains("retrace:   210000021 was computed from ") { "210000021 was computed from 2 values at " } else { "22677 was computed from 2 values at " };
        assert_eq!(a.line_said(said), marker_line(CUTS, "PRODUCT4"), "{build}: {}", a.text());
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
            // Optimised, the line of the sum is not said of `orto` and `xorto`; the ignored row below asks.
            if build == "optimised" && matches!(mode, "orto" | "xorto") { continue; }
            let Some(a) = explained(program, mode) else { return };
            // Code that isn't optimised keeps the product on the stack before it adds it, and nothing says there that its lowest byte is 0.
            if matches!(mode, "addthree" | "addten") && build == "debug" { assert_eq!(a.line_said(&format!("{part} was computed from 2 values at ")), marker_line(CUTS, "READERS"), "{mode}: {}", a.text()); continue; }
            assert_eq!(a.line_said(&format!("{word} was computed from 2 values at ")), marker_line(CUTS, marker), "{build} {mode}: {}", a.text());
            for of in ["7 (", "1027 ("] { assert!(a.text().contains(&format!("retrace:     {of}")), "{build} {mode}: {of}: {}", a.text()); }
            assert!(!a.text().contains(&format!("retrace:   {part} was computed")), "{build} {mode}: {}", a.text());
        }
        // Of two constants nothing says whether the word is one number. The sum made what lies in that place all the same, of what each of them has there. Where the word is said, a `u32` of the
        // program's, the sum's line has to follow, with what went into the word.
        for (mode, part, word, marker) in [("addtok", 11, 2819, "ADDTO"), ("ortok", 7, 1795, "ORTO")] {
            let Some(a) = explained(program, mode) else { return };
            let of_the_word = a.text().contains(&format!("retrace:   {word} was computed from "));
            // Optimised, one instruction takes the 8 bits out.
            let last = if build == "debug" { 31 } else { 15 };
            if of_the_word { assert_eq!(a.line_said(&format!("{part} is bits 8 to {last} of {word} at ")), marker_line(CUTS, "READERS"), "{build} {mode}: {}", a.text()); }
            let (made, from) = if of_the_word { (word, "1027 (") } else { (part, "4 (") };
            assert_eq!(a.line_said(&format!("{made} was computed from 2 values at ")), marker_line(CUTS, marker), "{build} {mode}: {}", a.text());
            for of in ["7 (", from] { assert!(a.text().contains(&format!("retrace:     {of}")), "{build} {mode}: {of}: {}", a.text()); }
            assert!(!a.text().contains("could not follow it further"), "{build} {mode}: {}", a.text());
        }
        // The same of a product. Its register was asked about again and again, as each answer led back to it: `explain` did not end, and `explained` stops it then.
        let Some(a) = explained(program, "addthreek") else { return };
        // Optimised, the line of the sum is not said: the ignored row below.
        if build == "optimised" { assert!(a.text().contains("retrace:   25 is bits 8 to 15 of a longer value"), "{build}: {}", a.text()); continue; }
        assert_eq!(a.line_said("25 was computed from 2 values at "), marker_line(CUTS, "READERS"), "{build}: {}", a.text());
        assert_eq!(a.text().matches("25 is bits ").count(), 0, "{build}: {}", a.text());
    }
}

#[test]
#[ignore = "optimised, the line of the sum that shifted a number to its place is not said"]
fn a_member_has_the_line_of_the_sum_that_shifted_to_it_in_optimised_code() {
    for (mode, word, marker) in [("orto", 1795, "ORTO"), ("xorto", 771, "XORTO")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert_eq!(a.line_said(&format!("{word} was computed from 2 values at ")), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
    let Some(a) = explained(BOTH_CUTS[1].1, "addthreek") else { return };
    assert_eq!(a.line_said("25 was computed from 2 values at "), marker_line(CUTS, "ADDTHREE"), "{}", a.text());
}

/// What a number was put beside in a word has no part in it: 17 and 4 made the 5 that another number, 18, lies below, and that is read back out of the upper half of a byte.
#[test]
fn a_number_is_not_made_of_what_it_was_put_beside() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "brighter") else { return };
        assert_eq!(a.steps()[0], "computed 42 from 0, 0, 21", "{build}: {}", a.text());
        assert!(!a.text().contains("4279566336"), "the members of a struct as one number: {build}: {}", a.text());
        for (mode, said) in [("topwords", "topwords"), ("quadwords", "20 was computed from 5, bits 4 to 7 of a longer value, at ")] {
            let Some(a) = explained(program, mode) else { return };
            if mode == "quadwords" { assert_eq!(a.line_said(said), marker_line(CUTS, "QUADWORDS"), "{build}: {}", a.text()); }
            assert_eq!(sorted(a.steps().iter().find(|s| s.starts_with("computed 5 ")).unwrap()), sorted("computed 5 from 17, 4"), "{mode} {build}: {}", a.text());
            assert_eq!(a.line_said("5 was computed from 2 values at "), marker_line(CUTS, "WORDS4"), "{mode} {build}: {}", a.text());
            // Its bytes lie in memory in the other order, and optimised code doesn't turn them back for four bits: 4688 is 20498 read so.
            if (build, mode) == ("optimised", "topwords") {
                assert_eq!(a.line_said("5 is bits 4 to 7 of a longer value at "), marker_line(CUTS, "TOPWORDS"), "{}", a.text());
                assert!(!a.says_number("4688"), "{}", a.text());
            }
        }
    }
}

/// `n.to_be_bytes()` of a parameter cuts nothing, and neither the bytes as they lie in memory after it nor what the register had between the two steps of it is a number of the program's. A copy changes
/// nothing of that. Nor is the lower half of a `u64` one, where a step on 4 bytes took the lowest byte of it.
#[test]
fn a_number_that_no_line_had_is_not_said() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, never, cuts_nothing, whole) in [("be2", "10", &["307232768", "4688"][..], Some("PUTBE2"), "20498"), ("becopy", "10", &["307232768", "4688"], Some("PUTPORT"), "20498"),
                                                    ("be8", "10", &["1446253136", "504403159711748688", "4688"], Some("PUTBE8"), "5769731616586858503"), ("lowoflong", "207", &["223695"], None, "12885125583")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.says_number(value) && a.text().contains(whole), "{mode} {build}: {}", a.text());
            for n in never { assert!(!a.says_number(n), "{n}, {mode} {build}: {}", a.text()); }
            if let Some(line) = cuts_nothing { assert!(!a.lines_claimed().contains(&marker_line(CUTS, line)), "{mode} {build}: {}", a.text()); }
        }
    }
}

/// A byte that was kept over a print and made longer or stored after it was cut before: by the caller, by the sum in a type of 8 bits, or on the line of the cast. The line after the print cut nothing,
/// and two bytes that were given by value are no number.
#[test]
fn a_line_that_only_made_a_kept_byte_longer_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, byte, no_cut, never) in [("keepshort", "188", "KEEPSHORT", "none"), ("sumkept", "13", "SUMWIDE", "none"), ("bytekept", "173", "KEPTPUT", "none"), ("firstof2", "44", "FIRSTOF2", "5420")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.says_number(byte) && !a.says_number(never), "{mode} {build}: {}", a.text());
            let at = format!("{CUTS}:{}", marker_line(CUTS, no_cut));
            // `cut before or when` that line ran is no word of its cutting anything.
            let cut = |l: &&String| l.starts_with(&format!("retrace:   {byte} is ")) && ![", computed in ", ", cut before or when "].iter().any(|w| l.contains(w)) && l.contains(&at);
            assert!(!a.text.iter().any(|l| cut(&l)), "{mode} {build}: {}", a.text());
        }
    }
}

/// A function that was given a number whole, or had it back whole from another, cut it, also where a mask of 4 bytes found the number by itself in the lower half, and where the register had been put away for a print.
#[test]
fn a_function_that_had_a_number_whole_cut_it() {
    for (mode, marker) in [("slot64", "SLOT64"), ("keptlong", "KEPTLONG"), ("keptmore", "KEPTLONG"), ("taillow", "TAILLOW"), ("kept32", "KEPT32")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(a.lines_claimed().contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
        // The function that parsed the 70700 cut nothing of it, and neither did its line.
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   44 is ") && l.contains("number_in")), "{mode}: {}", a.text());
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   44 is ") && l.contains(&format!("{CUTS}:{}", marker_line(CUTS, "NUMBERIN")))), "{mode}: {}", a.text());
    }
    // In the unoptimised build too, where the lower half has nothing above the 11 bits, and the upper one has.
    // A mask of 4 bytes after a cast found the number by itself.
    let Some(a) = explained(BOTH_CUTS[0].1, "slot32") else { return };
    assert!(a.says_number("700") && !a.lines_claimed().contains(&marker_line(CUTS, "SLOT32")), "{}", a.text());
    // What was cut before the print is only made longer after it, and so is what a function was given as a byte by one that ended in its call, which leaves no `bl`.
    for (mode, marker) in [("keptsum", "KEPTSUMPUT"), ("tailwide", "TAILPUT")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(!a.lines_claimed().contains(&marker_line(CUTS, marker)), "{mode}: {}", a.text());
        // The line that parsed the 70700 has all of it, beside the tag of its `Ok`.
        let parsed = format!("{CUTS}:{}", marker_line(CUTS, "NUMBERIN"));
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   44 is ") && (l.contains(&parsed) || l.contains("in cuts::number_in"))), "{mode}: {}", a.text());
    }
}

#[test]
#[ignore = "the line that cut a number of 64 bits to the 700 is not said, which 0.5.2 names of slot64: ret64 optimised, slot64 without optimisation"]
fn a_function_that_had_a_number_of_8_bytes_whole_cut_it() {
    let Some(a) = explained(BOTH_CUTS[1].1, "ret64") else { return };
    assert!(a.lines_claimed().contains(&marker_line(CUTS, "RET64")), "{}", a.text());
    let Some(a) = explained(BOTH_CUTS[0].1, "slot64") else { return };
    assert_eq!(a.lines_about("700"), [marker_line(CUTS, "SLOT64")], "{}", a.text());
}

/// A function that returns a `u32` leaves the upper half of its `u64` in the register, and the caller that makes the result longer takes it away. The caller cut nothing.
#[test]
fn a_caller_that_makes_a_lower_half_longer_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "lowof64") else { return };
        let widens = format!("{CUTS}:{}", marker_line(CUTS, "WIDEN64"));
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   1565866 is ") && !l.contains(", cut before or when ") && l.contains(&widens)), "{build}: {}", a.text());
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "SEVEN64")), "{build}: {}", a.text());
    }
}

/// A cast on the line of the sum leaves no step of its own in optimised code: the store on the next line, or what makes the byte longer there, cut nothing, and neither did the closing brace of a function
/// that returns the byte as C has it. The line of the sum is said.
#[test]
fn the_line_after_a_cast_did_not_cut_the_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, no_cut, sum) in [("nextsum", "NEXTPUT", "NEXTSUM"), ("nextwide", "NEXTWIDE", "NEXTBYTE"), ("cret", "CRETEND", "CRET"), ("wholenext", "WHOLEPUT", "WHOLESUM"), ("hinext", "HIPUT", "HICAST")] {
            let Some(a) = explained(program, mode) else { return };
            let at = |marker| format!("{CUTS}:{}", marker_line(CUTS, marker));
            let cut = |l: &&String| l.starts_with("retrace:   45 is ") && !l.contains(", computed in ") && !l.contains(", cut before or when ") && l.contains(&at(no_cut));
            assert!(!a.text.iter().any(|l| cut(&l)), "{mode} {build}: {}", a.text());
            assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, sum)), "{mode} {build}: {}", a.text());
        }
        // Here every step of the function has the line of its closing brace, which cut nothing.
        let Some(a) = explained(program, "cpar") else { return };
        assert!(a.says_number("45") && !a.lines_claimed().contains(&marker_line(CUTS, "CPAREND")), "{build}: {}", a.text());
    }
}

/// Where optimised code leaves open what a value was cut from, the line of the cut is said, also where the value was kept over a call first (T5-ds), and the line of what calculated its bits (T5-dr).
#[test]
fn the_line_that_took_a_value_out_is_said_where_nothing_says_of_what() {
    for (mode, marker) in [("bytefar", "BYTEW"), ("octetfar", "OCTETW"), ("innerfar", "INNERW"), ("under0", "LOW8OF"), ("seekposfar", "SEEKSPLIT"), ("seeknegfar", "SEEKSPLIT"), ("wirelow", "WIRELOW"), ("bywide", "BYWIDE"),
                           ("putk", "PUTK"), ("givenbyte", "SUM19")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        // Of two functions of the same instructions one stays, with its lines.
        let same = match mode { "bytefar" => "TINTREAD", "innerfar" => "MID24", _ => marker };
        assert!([marker, same].iter().any(|m| a.lines_claimed().contains(&marker_line(CUTS, m))), "{mode}: {}", a.text());
    }
    for mode in ["c_lowkept2", "c_eorkept2", "c_hashkept2", "c_held2"] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        let marker = mode.trim_end_matches('2').to_uppercase().replace("C_", "C");
        assert!(a.text().contains(&format!("cuts_c.c:{}", marker_line("c/cuts_c.c", &marker))), "{mode}: {}", a.text());
    }
}

/// A port that lies in memory in the network's order is turned back before a mask takes its lowest bits: it is the program's number, and the two bytes as they lie there, 34065, are none.
#[test]
fn a_port_that_was_turned_back_keeps_its_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, marker, value, part) in [("portlow", "LOWPORT", "133", "the low byte of 4485 at "), ("portten", "TENPORT", "389", "bits 0 to 9 of 4485 at ")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.says_number("34065") && !a.says_number("293928960") && !a.lines_claimed().contains(&marker_line(CUTS, "TOWIRE")), "{mode} {build}: {}", a.text());
            // Optimised code took the bits of the bytes as they lay in memory, and turned them after that or not at all: of no number that is known, and the line is.
            match (build, mode) {
                ("debug", _) => assert_eq!(a.line_said(&format!("{value} is {part}")), marker_line(CUTS, marker), "{mode}: {}", a.text()),
                (_, "portlow") => assert_eq!(a.line_said("133 is bits 8 to 15 of a longer value at "), marker_line(CUTS, marker), "{}", a.text()),
                _ => assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, marker)) && a.text().contains("389 was made of bytes that lie in memory in the other order"), "{}", a.text()),
            }
        }
    }
}

/// What a register has between the two instructions that turn a port's bytes round, 0x85110000, is no number of the program's, and the line that turned them cut nothing.
#[test]
fn what_a_port_is_while_it_is_turned_round_is_not_named() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "portraw") else { return };
        assert!(!a.says_number("2232483840") && !a.lines_claimed().contains(&marker_line(CUTS, "TOWIRE")), "{build}: {}", a.text());
        // It has 16 bits, and no line took more of them.
        assert_eq!(a.line_said("8 is bits 12 to 15 of a longer value at "), marker_line(CUTS, "RAWPORT"), "{build}: {}", a.text());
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

/// The characters of a text are no words, and the number that was parsed from them is one: it is said in optimised code as well.
#[test]
fn the_low_byte_of_a_parsed_number_is_said_with_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "textlow") else { return };
        // Nothing shows that main's cast made the byte: its line is right where it is said, and no other one is.
        let said = a.text().contains("44 is the low byte of 300 at ");
        assert!(said || a.text().contains("44 may have been a number of its own in 300") || build == "debug" && a.bare("44 is the low byte of 300", (CUTS, line_of("\"textlow\" =>"))) > 0, "{build}: {}", a.text());
        if said { assert_eq!(a.line_said("44 is the low byte of 300 at "), line_of("\"textlow\" =>"), "{build}: {}", a.text()); }
        assert!(!a.text().contains("a longer value"), "{build}: {}", a.text());
    }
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
    // The word is one `u32`, and its bits are said as well, if the sum that made it follows with its own line.
    if a.text().contains("retrace:   5 is bits ") {
        assert_eq!((a.line_said("5 is bits 8 to 15 of 1283 at "), a.line_said("1283 was computed from 1027 at ")), (marker_line(CUTS, "LOCKED"), marker_line(CUTS, "LOCKREAD")), "{}", a.text());
    } else {
        assert_eq!(a.line_said("5 was computed from 4, bits 8 to 15 of 1027, at "), marker_line(CUTS, "LOCKREAD"), "{}", a.text());
    }
    let Some(a) = explained(retrace_guest::CUTS_O, "locked") else { return };
    assert_eq!((a.line_said("5 is bits 8 to 15 of 1283 at "), a.line_said("1283 was computed from 1027 at ")), (marker_line(CUTS, "LOCKED"), marker_line(CUTS, "LOCKREAD")), "{}", a.text());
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
            assert_eq!(a.line_said(&format!("{value} was computed from ")), marker_line(CUTS, &mode.to_uppercase()), "{mode} {build}: {}", a.text());
        }
        // From memory, an optimised build loads 2 bytes of it, and what those are of is said where they were used and where the code has it. A debug build calculates with all 4.
        let Some(a) = explained(program, "angle16m") else { return };
        let (a, named) = if build == "debug" { (a, "4294967266 (-30 as i32)") } else { (open(a, "4294967266 (-30 as i32)"), "65506, the low 2 bytes of a longer value") };
        assert_eq!(a.line_said(&format!("330 was computed from {named}")), marker_line(CUTS, "ANGLE16"), "{build}: {}", a.text());
        let constant = if build == "debug" { format!("{named} is a constant") } else { "65506 may be the low 2 bytes of a longer value, a constant".to_string() };
        assert!(a.text().contains(&format!("{constant} in the code of cuts::main")), "{build}: {}", a.text());
    }
}

/// Debug only: what a step calculated with is what its register had, however few bytes of it go on. 99000 and 1068 were added, and not the 184 and 44 that their low bytes are, whether they come from
/// memory or from a text, and whether the cut and the next sum are on one line or in two functions.
#[test]
fn an_operand_is_what_the_step_that_calculated_with_it_had() {
    for (mode, made) in [("gaugecut", "computed 233 from 99000, 1068"), ("gaugewrap", "computed 34537 from 99000, 1068"), ("gaugespan", "computed 3000000000 from 1703000000000, 1700000000000")] {
        for mode in [mode.to_string(), format!("text{mode}")] {
            // Of the three built of `from`'s numbers only low bytes go into the result, and the check notes that.
            let noted = matches!(mode.as_str(), "gaugecut" | "gaugewrap" | "gaugespan");
            let env: &[(&str, &str)] = if noted { &[(util::SENTENCES, "1")] } else { &[] };
            let Some((a, stderr)) = explained_with(BOTH_CUTS[0].1, &[&mode], env) else { return };
            assert!(!noted || stderr.contains(util::NAMES_MORE) && !stderr.contains(util::NOT_BORNE_OUT) && !stderr.contains(util::LEFT_MORE), "{mode}: {stderr}");
            assert_eq!(sorted(&a.steps()[0]), sorted(made), "{mode}: {}", a.text());
            for part in ["33464", "2192950784", "3487918080"] { a.never_has(part, &mode); }
        }
    }
    // Two bytes of one number that are added are two numbers, and 33464 is none. A number that is put together of them is one.
    for mode in ["gaugebytes", "textgaugebytes"] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert_eq!(a.steps()[0], "computed 314 from 184, 130", "{mode}: {}", a.text());
        a.never_has("33464", mode);
    }
    // Of two bytes, of four, and of two turned round.
    for (mode, made) in [("gaugejoined", "33465 from 33464"), ("textgaugejoined", "33465 from 33464"), ("textgaugewhole", "305419897 from 305419896"), ("textgaugeturned", "11269 from 1068")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert_eq!(a.steps()[0], format!("computed {made}"), "{mode}: {}", a.text());
    }
    // The assert expected 44, which is the low byte of 1068: that is no reason to say it of the 1068.
    let Some(a) = explained(BOTH_CUTS[0].1, "gaugelow") else { return };
    assert!(sorted(&a.steps()[0]) == sorted("computed 233 from 99000, 1068") && !a.text().contains("the value the assert expected"), "{}", a.text());
}

/// Debug only: what the program had taken out of a number before it calculated is what it calculated with. A mask, a cast or a shift down that did that is no calculation, and its line's number
/// stays the part. So does a number that a shift up had made another one of.
#[test]
fn a_part_that_was_taken_before_the_calculation_stays_a_part() {
    for (mode, made) in [("masked", "552 from 184, 3"), ("low", "191 from 184"), ("third", "61 from 184, 3"), ("signed", "-65 from -72"), ("upper", "137 from 130"), ("both", "228 from 184, 44"), ("small", "201 from 200"),
        ("clow", "187 from 184"), ("cint", "705032709 from 705032704")] {
        // Of `third` the step left more than the 61, and the check notes that.
        let noted = mode == "third";
        let env: &[(&str, &str)] = if noted { &[(util::SENTENCES, "1")] } else { &[] };
        let Some((a, stderr)) = explained_with(BOTH_CUTS[0].1, &[&format!("textgauge{mode}")], env) else { return };
        assert!(!noted || stderr.contains(util::LEFT_MORE) && !stderr.contains(util::NOT_BORNE_OUT) && !stderr.contains(util::NAMES_MORE), "{mode}: {stderr}");
        assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {made}")), "{mode}: {}", a.text());
    }
    let Some(a) = explained(BOTH_CUTS[0].1, "c_upthree0") else { return };
    assert_eq!(a.line_said("4803 was computed from 300 at "), marker_line("c/cuts_c.c", "CUPTHREEUP"), "{}", a.text());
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
                // Of one of the two C builds of `c_next` the 8079 can be part of a longer value.
                let start = if mode == "c_next2" { "8080 was computed from 8079, which may be part of a longer value, at " } else { start };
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

/// Two numbers whose optimised code has, for the instruction that cut one, the line of the statement beside the cut: that line is `near`, and `at` would be wrong (ds20).
#[test]
fn a_cut_that_has_the_line_of_a_neighbour_is_said_near_it() {
    for mode in ["kindtwo", "parsetwo"] {
        let Some(a) = as_said(retrace_guest::CUTS_O, mode) else { return };
        assert!(a.text.iter().any(|l| l.contains(" near ") && l.contains(CUTS)), "{mode}: {}", a.text());
        assert_eq!(a.text.iter().filter(|l| *l == util::NEAR).count(), 1, "{mode}: {}", a.text());
    }
}

/// The line that an optimised build has for an instruction can be that of the statement beside it, or the call of a function that was inlined, so it is `near` that one, in the
/// text and in the JSON, and what that means is said once. In a debug build it is the statement's own.
#[test]
fn a_line_of_optimised_code_is_said_to_be_near() {
    for (mode, said, own, others) in [
        ("spent", "7 was computed from 2 values", "LEFT", &["ENOUGH"][..]),
        ("twins", "42 was computed from 2 values", "TWIN2", &["TWIN1"]),
        ("tripled", "12 was computed from 4", "INLOOP", &["STEPS"]),
        ("taxed", "121 was computed from 2 values", "TAX", &["TAXED"]),
        ("exceeds", "could not follow it further: it was decided by a comparison", "EXCEEDS", &[]),
    ] {
        for (build, program) in BOTH_CUTS {
            let Some(a) = as_said(program, mode) else { return };
            let word = if build == "optimised" { "near" } else { "at" };
            // Optimised, the 4 of `tripled` is read with the bytes beside it.
            let said = if mode == "tripled" && build == "optimised" { "12 was computed from the 8 bytes at " } else { said };
            let line = a.line_said_by(said, word);
            assert!(mode != "tripled" || build != "optimised" || a.text.iter().any(|l| l.contains(said) && l.contains("(4 as one number)")), "{mode} {build}: {}", a.text());
            let allowed: Vec<u64> = others.iter().filter(|_| build == "optimised").chain([&own]).map(|marker| marker_line(CUTS, marker)).collect();
            assert!(allowed.contains(&line), "{mode} {build}: line {line} is none of {allowed:?}:\n{}", a.text());
            assert_eq!(a.text.iter().filter(|l| *l == util::NEAR).count(), usize::from(build == "optimised"), "{mode} {build}: {}", a.text());
            // Beside each line of the JSON.
            let origin = &a.op["origin"];
            let mut places: Vec<&Value> = origin["steps"].as_array().into_iter().flatten().flat_map(|s| s["lines"].as_array().unwrap()).collect();
            places.extend(Some(&origin["stopped_at"]).filter(|at| at.is_object()));
            assert!(!places.is_empty() && places.iter().all(|at| at["near"].as_bool() == (build == "optimised").then_some(true)), "{mode} {build}: {}", a.op);
        }
    }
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

/// Optimised code loads two numbers side by side as one too, and calculates with both, so of what it loaded only this is said: what the memory held there. A debug build loads each number by itself.
#[test]
fn what_optimised_code_loaded_is_what_the_memory_held() {
    let [(_, debug), (_, optimised)] = BOTH_CUTS;
    let is_said = |l: &str| l.strip_prefix("retrace:     the ").and_then(|l| l.split_once(" at 0x")).is_some_and(|(bytes, l)| (bytes == "byte" || bytes.ends_with(" bytes")) && l.contains(" as one number)"));
    for (mode, listed) in [("summed", 3), ("divu", 2), ("one32", 2)] {
        let Some(a) = with_memory(optimised, mode) else { return };
        assert_eq!(a.text.iter().filter(|l| is_said(l)).count(), listed, "{mode}: {}", a.text());
        for input in a.op["origin"]["steps"][0]["inputs"].as_array().unwrap() { assert_eq!(input["as_one_number"], true, "{mode}: {input}"); }
        let Some(a) = with_memory(debug, mode) else { return };
        assert!(!a.text().contains("as one number") && !a.op.to_string().contains("as_one_number"), "{mode} debug: {}", a.text());
    }
    // How every row that both builds share reads those words.
    for (said, number) in [
        ("retrace:   72 was computed from the byte at 0x16fdfd0c (6 as one number) at /w/a.rs:3", "retrace:   72 was computed from 6 at /w/a.rs:3"),
        ("retrace:   251 was computed from the byte at 0x16fdfd0c (51 as one number) at /w/a.rs:3", "retrace:   251 was computed from the byte 51 at 0x16fdfd0c at /w/a.rs:3"),
        ("retrace:   48 was computed in 4 bytes from the 4 bytes at 0x16fdfd0c (4294966996 or -300 as one number), and constants in the code, at /w/a.rs:3", "retrace:   48 was computed in 4 bytes from 4294966996 (-300 as i32), and constants in the code, at /w/a.rs:3"),
        ("retrace:     the 2 bytes at 0x16fdfd0c (300 as one number), which may be part of a longer value", "retrace:     300 (2 bytes at 0x16fdfd0c), which may be part of a longer value"),
        ("retrace:   what the 4 bytes held (300 as one number) was computed from 2 values at /w/a.rs:3:", "retrace:   300 was computed from 2 values at /w/a.rs:3:"),
        ("retrace:     300 (4 bytes at 0x16fdfd0c)", "retrace:     300 (4 bytes at 0x16fdfd0c)"),
    ] { assert_eq!(util::memory_as_a_number(said), number); }
}

/// The number that the assert expected was there, and a line made another one of it: by a division, by a shift, which is a division by 4 that the compiler knows, and by a cast.
/// That line is the answer, whether a step or a load had the number, and the chase ends.
#[test]
fn the_line_that_made_another_number_of_the_expected_one_is_the_answer() {
    for (mode, value, right, marker) in [("splitx", "42", "168", "SPLIT"), ("quarter", "42", "168", "QUARTER"), ("quarterm", "42", "168", "QUARTER")] {
        for (build, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            // Optimised, of `quarterm` the 168 is not named: the part is said at the line, and then what the code's constant may give.
            if build == "optimised" && mode == "quarterm" {
                assert_eq!(a.line_said("42 is bits 2 to 63 of a longer value at "), marker_line(CUTS, marker), "{mode}: {}", a.text());
                assert!(a.text.iter().any(|l| l == "retrace:   42 may be bits 2 to 31 of a longer value, a constant in the code of cuts::main"), "{mode}: {}", a.text());
                continue;
            }
            // Optimised, of `quarter` the part is said first, and then the 168.
            if build == "optimised" && mode != "splitx" { assert_eq!(a.steps(), [format!("part {value}"), format!("computed {right}")], "{mode} {build}: {}", a.text()); }
            else { assert_eq!(a.steps(), [format!("computed {value} from {right}")], "{mode} {build}: {}", a.text()); }
            let said = if build == "optimised" && mode != "splitx" { format!("{value} is bits 2 to 63 of {right}") } else { format!("{value} was computed from {right}") };
            assert_eq!(a.line_said(&format!("{said}, the value the assert expected, at ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
            let step = &a.op["origin"]["steps"][0];
            let expected = if build == "optimised" && mode != "splitx" { &step["expected"] } else { &step["inputs"][0]["expected"] };
            assert_eq!(*expected, true, "{mode} {build}: {}", a.op);
        }
    }
}

/// The store in its function cut what `!x` made. Main's line only read the byte. Of a `u8` the register has more after a `!` than the program, so the longer number is left open.
#[test]
fn a_number_that_was_turned_round_is_cut_where_its_byte_was_stored() {
    let Some(a) = explained(BOTH_CUTS[0].1, "turnedround") else { return };
    let a = open(a, "1004");
    let [cut, made] = if a.text().contains("4294966291 (-1005 as i32) was computed from ") { ["19 is the low byte of 4294966291 (-1005 as i32) at ", "4294966291 (-1005 as i32) was computed from 1004 at "] }
        else { ["19 is the low byte of a longer value at ", "19 was computed from 236, the low byte of a longer value, at "] };
    assert_eq!([a.line_said(cut), a.line_said(made)], [marker_line(CUTS, "TURNEDCUT"), marker_line(CUTS, "TURNEDROUND")], "{}", a.text());
}

/// Optimised code calculates only what is needed of a number: 0x34 of `^ 0x1234`, and all 4 bytes of a product of a `u16`. What its register has is nobody's.
#[test]
fn what_optimised_code_left_above_a_byte_is_not_said_to_be_a_number() {
    // The byte that is kept; the longer number that the calculation made of the program's (not said, by T5-db; of mid16, what only a register had); and how far above the cut the calculation is.
    for (mode, never, cut, byte, longer, back) in [("xorconst", "984", "XORCUT", "216", "4568", 1), ("mid16", "13300", "MIDCUT", "244", "212800", 1), ("addconst", "980", "ADDCUT", "212", "2004", 1),
                                                   ("xorwait", "984", "WAITCUT", "216", "4568", 2), ("addwait", "980", "ADDWAITCUT", "212", "2004", 2), ("addchain", "297920", "CHAINCUT", "192", "609216", 1)] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        // One instruction can have the line that keeps the byte: that one did both.
        let stops = a.text().contains("may have been a number of its own in a longer value");
        let line = marker_line(CUTS, cut);
        assert!(!a.says_number(longer) && a.lines_about(byte).iter().all(|&l| l == line || l == line - back), "{mode}: {}", a.text());
        assert!(!a.says_number(never) && (stops || a.lines_of(CUTS).contains(&marker_line(CUTS, cut))), "{mode}: {}", a.text());
    }
    // A function that was given the number whole took some of its higher bits. Its line is known, whatever the number was.
    let Some(a) = explained(BOTH_CUTS[1].1, "mid24") else { return };
    assert_eq!(a.line_said("could not follow it further: 67 was cut from a longer value at "), marker_line(CUTS, "MID24"), "{}", a.text());
    assert!(!a.text().contains(" was computed from "), "{}", a.text());
    // So it is where a step between the two only put the number in a word with another one.
    let Some(a) = explained(BOTH_CUTS[1].1, "nib12") else { return };
    assert_eq!(a.line_said("could not follow it further: 12 was cut from a longer value at "), marker_line(CUTS, "NIB12"), "{}", a.text());
    assert!(!a.text().contains("12 was computed from "), "{}", a.text());
}

/// `u32::from(a) + u32::from(b)` made a longer number, which waited in a register that the next print put on its stack, and another line cut it after that. The sum's line didn't make the 66.
#[test]
fn a_sum_that_waited_in_a_register_is_not_named_for_the_byte_that_was_cut_later() {
    let Some(a) = explained(BOTH_CUTS[1].1, "widewait") else { return };
    assert!(a.text().contains("retrace:   last write: ") && !a.text().contains("retrace:   66 was computed"), "{}", a.text());
    assert_eq!(a.line_said("66 is the low byte of a longer value at "), marker_line(CUTS, "WAITLOW"), "{}", a.text());
    let Some(a) = explained(BOTH_CUTS[0].1, "widewait") else { return };
    let said = [a.line_said("66 is the low byte of 322 at "), a.line_said("322 was computed from 3 values at ")];
    assert_eq!(said, [marker_line(CUTS, "WAITLOW"), marker_line(CUTS, "WIDEWAIT")], "{}", a.text());
}

/// A function that is given a `u8` didn't cut it, though its caller leaves what the number had above that in the register. One that is given the number whole did.
#[test]
fn a_function_that_was_given_a_byte_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "givenbyte") else { return };
        assert!(a.text().contains("168") && !a.lines_claimed().contains(&marker_line(CUTS, "PUTGIVEN")), "{build}: {}", a.text());
        let Some(a) = explained(program, "givenwhole") else { return };
        // A debug build stores the lowest byte of a number that it has whole both where it cuts it and where it copies what was cut, so the line is left out there. Version 0.5.2 didn't say it.
        let (about, cut) = (a.lines_about("208"), marker_line(CUTS, "PUTWHOLE"));
        assert!((build == "debug" || !about.is_empty()) && about.iter().all(|&line| line == cut), "{build}: {}", a.text());
        assert!(a.text().contains("208 is the low byte of 720") && a.line_said("720 was computed from 2 values at ") == marker_line(CUTS, "SUM21"), "{build}: {}", a.text());
    }
}

/// The line that kept a byte of an `i16` is known, though the -504 lies in 4 bytes of a register that say nothing of its type.
#[test]
fn a_line_that_cut_a_number_before_a_wait_is_said_where_the_answer_stops() {
    let Some(a) = explained(BOTH_CUTS[0].1, "negwait") else { return };
    // The line that cut it, or the function whose result it cut, and then the line is the last write's.
    let cut = marker_line(CUTS, "NEGWAIT");
    let of = a.text.iter().any(|l| l.starts_with("retrace:   8 is the low byte of a longer value, computed in cuts::wait_16 at ")) && a.text.iter().any(|l| l.contains("last write: cuts::main at ") && l.contains(&format!("cuts.rs:{cut} on ")));
    assert!(of || a.line_said("8 is the low byte of a longer value at ") == cut, "{}", a.text());
    assert!(a.text().contains("8 may have been a number of its own") && !a.text().contains(" was computed from "), "{}", a.text());
}

/// `(a - b) as u8` on one line, with the difference that the assert expected: the answer has the two numbers.
#[test]
fn one_line_that_calculated_the_expected_number_and_cut_it_is_said_with_what_it_calculated_with() {
    let Some(a) = explained(BOTH_CUTS[0].1, "oneline") else { return };
    // `push` is given the byte, and no instruction of its own shows where that was cut.
    let whole = a.bare("251 is the low byte of 4294967291 (-5 as i32), the value the assert expected", (CUTS, marker_line(CUTS, "ONELINE"))) > 0;
    let said = if whole { "4294967291 (-5 as i32) was computed from 2 values at " } else { "251 was computed from 2 values at " };
    assert_eq!(a.line_said(said), marker_line(CUTS, "ONELINE"), "{}", a.text());
    assert!(a.says_number("17") && a.says_number("22"), "{}", a.text());
    assert!(whole || !a.text().contains("the value the assert expected"), "{}", a.text());
}

/// The same line with numbers that don't fit in the byte: said as their low bytes, 225 and 232, they are not what 249 was computed from. The answer has the cut of the -7.
#[test]
fn one_line_that_cut_the_expected_number_is_not_said_with_the_low_bytes_of_what_it_calculated_with() {
    let Some(a) = explained(BOTH_CUTS[0].1, "drift") else { return };
    // The cut names the -7, with its line. Or that is said without one, as `push` was given the byte, and what made the -7 has the line.
    let cut: Vec<_> = a.text.iter().filter(|l| l.starts_with("retrace:   249 was computed from ")).collect();
    let line = format!("cuts.rs:{}", marker_line(CUTS, "DRIFTBY"));
    if cut.is_empty() {
        assert!(a.text().contains("retrace:   249 is the low byte of 4294967289 (-7 as i32), the value the assert expected\n"), "{}", a.text());
        assert_eq!(a.line_said("4294967289 (-7 as i32) was computed from 2 values at "), marker_line(CUTS, "DRIFTBY"), "{}", a.text());
    } else {
        assert!(matches!(cut.as_slice(), [l] if l.contains("-7") && l.contains(", the value the assert expected,") && l.ends_with(&line)), "{}", a.text());
    }
    assert!(!a.text().contains("225 (") && !a.text().contains("low byte of 993"), "{}", a.text());
}

/// With a println between the call and the line that uses the byte, the call's return is behind a system call. That line only widened what the function had cut. Where the function returned all
/// 4 bytes, that line did cut, and stays. The 305 was made in the function, with a 5 of the code's: optimised, nothing shows that all of it was needed (T5-db).
#[test]
fn a_line_that_widens_a_result_after_a_print_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "printwiden") else { return };
        assert!(a.text().contains("retrace:   last write: ") && !a.lines_claimed().contains(&marker_line(CUTS, "PRINTWIDEN")), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("305 was computed from 2 values at "), line_of_fn("cut_then_print"), "{}", a.text()); }
        else { assert!(!a.says_number("305"), "{}", a.text()); }
        let Some(a) = explained(program, "printcut") else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "PRINTCUT")), "{build}: {}", a.text());
    }
}

/// A number is read from a text, 1000 is added, and the next line keeps a byte of it, with no system call between. The digits are calculated with a 10 and a 48 of the code's, and what comes after
/// them is not exempt with them: optimised code adds 232, or takes 24 away, and neither 980 nor 1236 is a number of the program's.
#[test]
fn a_sum_with_a_number_from_a_text_is_said_only_where_it_is_the_programs() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "addtext") else { return };
        // As words: a line or a position can have the same digits.
        let never = a.text().split_whitespace().any(|word| ["980", "1236"].contains(&word.trim_end_matches([',', ':'])));
        assert!(a.text().contains("retrace:   last write: ") && !never, "{build}: {}", a.text());
        if build == "debug" {
            assert_eq!(a.line_said("212 is the low byte of 2004 at "), marker_line(CUTS, "TEXTCUT"), "{}", a.text());
            assert_eq!(a.line_said("2004 was computed from 1004, parsed from the text \"1004\""), marker_line(CUTS, "TEXTADD"), "{}", a.text());
        } else {
            let stops = a.text().contains("may have been a number of its own in a longer value");
            assert!(stops || a.lines_of(CUTS).contains(&marker_line(CUTS, "TEXTCUT")), "{}", a.text());
        }
    }
}

/// A sum of 6000 numbers has 12000 steps of registers, and which of them had a number of the code's is not asked by going back to the start for each: `explained` ends it after 300 s. The 736752
/// is the program's, and in optimised code it needn't be said.
#[test]
fn a_sum_over_many_numbers_that_is_cut_is_answered() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "addloop") else { return };
        // Where the answer stops short of the 736752, it has no calculation to say.
        if build == "optimised" && !a.text().contains("240 is the low byte of 736752 at ") {
            assert!(a.text().contains("could not follow it further") && !a.text().contains(" was computed from "), "{}", a.text());
        }
        if build == "optimised" && !a.text().contains("240 is the low byte of ") { assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "LOOPCUT")), "{}", a.text()); continue; }
        let longer = "240 is the low byte of a longer value at ";
        let said = if build == "optimised" && a.text().contains(longer) { longer } else { "240 is the low byte of 736752 at " };
        assert_eq!(a.line_said(said), marker_line(CUTS, "LOOPCUT"), "{build}: {}", a.text());
    }
}

/// The same sum with a number of the code's where something needed all of it: a store of 4 bytes, and a function that returns a `u32`.
#[test]
fn what_optimised_code_left_is_a_number_where_all_of_it_was_needed() {
    // Where the sum was made is said; the line that cut it is the ignored row below.
    for (mode, made) in [("addkept", "ADDKEPT"), ("addback", "ADDBACK")] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert!(a.text().contains(" is the low byte of 2004") && !a.text().contains("may have been"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("2004 was computed from 1004 at "), marker_line(CUTS, made), "{mode}: {}", a.text());
    }
    // A C function extends its result, so it needed all of it too.
    let Some(a) = explained(BOTH_CUTS[1].1, "c_addback2") else { return };
    assert_eq!(a.line_said("2004 was computed from 1004 at "), marker_line("c/cuts_c.c", "CADDBACK"), "{}", a.text());
}

#[test]
#[ignore = "optimised, the line that cut the sum to the byte is not said"]
fn what_optimised_code_left_has_the_line_that_cut_it() {
    // `add_kept` cuts on the line under its sum; main cuts what the other two return.
    for (mode, cut) in [("addkept", marker_line(CUTS, "ADDKEPT") + 1), ("addback", line_of("\"addback\" =>")), ("c_addback2", line_of("\"c_addback2\" =>"))] {
        let Some(a) = explained(BOTH_CUTS[1].1, mode) else { return };
        assert_eq!(a.line_said("212 is the low byte of 2004 at "), cut, "{mode}: {}", a.text());
    }
}

/// The same after twelve calls that print nothing: the search for the call that the byte came from went back over eight.
#[test]
fn a_line_that_widens_a_result_after_many_calls_did_not_cut_it() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "callswiden") else { return };
        assert!(a.text().contains("retrace:   last write: ") && !a.lines_claimed().contains(&marker_line(CUTS, "CALLSWIDEN")), "{build}: {}", a.text());
        if build == "debug" { assert_eq!(a.line_said("317 was computed from 2 values at "), line_of_fn("cut_then_call"), "{}", a.text()); }
        else { assert!(!a.says_number("317"), "{}", a.text()); }
        let Some(a) = explained(program, "callscut") else { return };
        assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "CALLSCUT")), "{build}: {}", a.text());
    }
}

/// A sum in C that waits in a register over a system call, which nothing puts on a stack: C leaves nothing above its numbers, so the store of one byte after it is a cut.
#[test]
fn a_cut_in_c_is_said_where_the_number_waited_over_a_system_call() {
    for (mode, program) in in_both(["c_waitcut0", "c_waitcut2"]) {
        let Some(a) = explained(program, mode) else { return };
        // Optimised, the sum's last step has a number of the code's, and nothing shows that all of it was needed: the cut is said, and the 329 needn't be.
        let longer = "73 is the low byte of a longer value, computed in _c_waitcut2 at ";
        let said = if mode == "c_waitcut2" && a.text().contains(longer) { longer } else { "73 is the low byte of 329 at " };
        // Where the answer stops short of the 329, it has no calculation to say, and not that number either.
        if mode == "c_waitcut2" && !a.text().contains("73 is the low byte of 329 at ") {
            assert!(a.text().contains("could not follow it further") && !a.text.iter().any(|l| l.contains(" was computed from ") && !l.starts_with("retrace:   could not")) && !a.says_number("329"), "{}", a.text());
        }
        // There the 29 is added after the call, and the answer ends at what it is added to: the store that is said to be the last write is the cut.
        if mode == "c_waitcut2" && !a.text().contains("73 is the low byte of ") { assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", "CWAITCUT")), "{}", a.text()); continue; }
        // Not optimised, that line stored the byte, and nothing else shows that it cut it: it is said of the last write.
        if mode == "c_waitcut0" && a.bare("73 is the low byte of 329", ("c/cuts_c.c", marker_line("c/cuts_c.c", "CWAITCUT"))) > 0 {
            assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", "CWAITCUT")), "{}", a.text());
            assert_eq!(a.line_said("329 was computed from 2 values at "), marker_line("c/cuts_c.c", "CWAITSUM"), "{}", a.text());
            continue;
        }
        let place = format!("cuts_c.c:{}", marker_line("c/cuts_c.c", "CWAITCUT"));
        let found: Vec<&String> = a.text.iter().filter(|l| l.strip_prefix("retrace:   ").is_some_and(|l| l.starts_with(said))).collect();
        assert!(found.len() == 1 && found[0].split(" on thread ").next().unwrap().ends_with(&place), "{mode}: {}", a.text());
    }
}

/// One line of C calculated a longer number, divided it and cut it. In optimised code a shift lies between the sum and the cut, and the sum left the number higher up in its register.
#[test]
fn a_number_that_one_line_calculated_divided_and_cut_has_its_line() {
    for (mode, program) in in_both(["c_blocks0", "c_blocks2"]) {
        let Some(a) = explained(program, mode) else { return };
        // Optimised, only 28 bits of the 300000000 are used, and they are said to be a part of it or of a longer value.
        let part = mode == "c_blocks2" && a.text.iter().any(|l| l.starts_with("retrace:     31564544 (") && l.ends_with(", bits 0 to 27 of a longer value"));
        assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", "CBLOCKS")) && (part || a.says_number("300000000")) && !a.text().contains("could not follow"), "{mode}: {}", a.text());
    }
    // The sum's line made no 19914 where the next one divided and cut.
    for (mode, program) in in_both(["c_blocknext0", "c_blocknext2"]) {
        let Some(a) = explained(program, mode) else { return };
        let sum = format!("c/cuts_c.c:{}", marker_line("c/cuts_c.c", "CBLOCKSUM"));
        assert!(a.says_number("19914") && !a.text.iter().any(|l| l.contains("19914 ") && l.trim_end_matches(':').ends_with(&sum)), "{mode}: {}", a.text());
    }
}

/// A mask in C after a system call: what it cut waited over the call in a register, and the answer has the cut's line all the same.
#[test]
fn a_mask_in_c_after_a_system_call_has_its_line() {
    for (mode, program) in in_both(["c_bare0", "c_bare2"]) {
        let Some(a) = explained(program, mode) else { return };
        let cut = marker_line("c/cuts_c.c", "CBARE");
        assert!(a.says_number("232"), "{mode}: {}", a.text());
        // Unoptimised C has the 1000 whole, and the mask's line is not said, which 0.5.2 didn't say either. It is right where it is said, and no other line of the function is.
        if mode == "c_bare0" {
            let others = a.text.iter().filter(|l| l.contains("cuts_c.c:") && !l.starts_with("retrace:   copied by ")).any(|l| !l.trim_end_matches(':').ends_with(&format!("cuts_c.c:{cut}")));
            let of = a.text().contains("232 is the low byte of 1000") || a.text().contains("232 may be the low byte of a longer value, a constant in the code of cuts::main");
            // The 1000 that Rust wrote for it has its line, without optimisation. No other line is said of the 232.
            let written: Vec<u64> = (program == BOTH_CUTS[0].1).then(|| marker_line(CUTS, "BAREFROM")).into_iter().collect();
            assert!(of && !others && a.lines_about("232") == written, "{}", a.text());
            continue;
        }
        assert!(a.lines_of("c/cuts_c.c").contains(&cut), "{mode}: {}", a.text());
    }
}

/// `all as u8` has no instruction in the function that returns it, and the caller's line only widens the byte: neither is named. The number that the assert expected is.
#[test]
fn the_expected_number_that_no_known_line_cut_is_followed_on() {
    let whole = |a: &Answer, said: &str, by: &str| a.bare(said, (CUTS, marker_line(CUTS, by)));
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "lastone") else { return };
        // The 1192 is no longer named: the 168 may be a byte of a constant.
        assert!(a.text.iter().any(|l| l == "retrace:   168 may be the low byte of a longer value, a constant in the code of cuts::main") && !a.says_number("1192"), "{build}: {}", a.text());
        // In a debug build the byte is taken in `into`, which is core's: main's line did not do it.
        let of_main = format!("{CUTS}:{}", marker_line(CUTS, "LASTCALL"));
        let computed_there = a.text.iter().any(|l| l.contains("computed in ") && l.ends_with(&of_main));
        assert!(!a.text().contains("168 was computed ") && !a.text().contains("168 was cut ") && !computed_there, "{build}: {}", a.text());
    }
    let Some(a) = explained(BOTH_CUTS[0].1, "rightcut") else { return };
    if whole(&a, "4467 is the low 2 bytes of 70003, the value the assert expected", "RIGHTCALL") == 0 {
        assert_eq!(a.line_said("4467 was computed from 70003, the value the assert expected, at "), marker_line(CUTS, "RIGHTCALL"), "{}", a.text());
    } else { assert_eq!(a.line_said("70003 was computed from 2 values at "), marker_line(CUTS, "RIGHTCUT"), "{}", a.text()); }
}

/// A number of two bytes whose last byte is kept: after that is said, the number is followed, and not its last byte. The sum that made it left the byte above that as it was, as
/// one of a shorter number does.
#[test]
fn a_number_is_followed_after_its_low_byte_was_kept() {
    for (mode, made) in [("lowest", "AGAIN"), ("lowest2", "AGAIN2")] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        assert_eq!(a.steps()[..2], ["part 201", "computed 457 from 456"], "{mode}: {}", a.text());
        assert_eq!(a.ran_line("201 is the low byte of 457"), marker_line(CUTS, "LOWEST"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("457 was computed from 456 at "), marker_line(CUTS, made), "{mode}: {}", a.text());
    }
    // Where the 300 comes from says that it is one number, in an optimised build too. The -100 beside the 156 is the same byte read with a sign.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "byteof") else { return };
        // Optimised, and of `c_byte2` in both builds, the 456 isn't said: the byte is "of a longer value", with the line and both inputs.
        let longer = |a: &Answer, line: u64| {
            assert_eq!(a.steps()[0], "part -56", "{build}: {}", a.text());
            assert_eq!([a.line_said("-56 is the low byte of a longer value at "), a.line_said("-56 was computed from 2 values at ")], [line; 2], "{build}: {}", a.text());
            assert!(a.text().contains(" 156 (-100 as i8) (1 byte at ") && a.text().contains("), the low byte of 300"), "{build}: {}", a.text());
        };
        if build == "optimised" { longer(&a, marker_line(CUTS, "BYTEOF")); } else {
        assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part -56", sorted("computed 456 from 300, 156")), "{build}: {}", a.text());
        assert_eq!([a.line_said("-56 is the low byte of 456 at "), a.line_said("456 was computed from 2 values at ")], [marker_line(CUTS, "BYTEOF"); 2], "{build}: {}", a.text());
        }
        // The same in C, which looks for no overflow.
        for mode in ["c_byte0", "c_byte2"] {
            let Some(a) = explained(program, mode) else { return };
            if mode == "c_byte2" { longer(&a, marker_line("c/cuts_c.c", "CBYTE")); continue; }
            assert_eq!((a.steps()[0].as_str(), sorted(&a.steps()[1])), ("part -56", sorted("computed 456 from 300, 156")), "{mode} {build}: {}", a.text());
            assert_eq!([a.line_said("-56 is the low byte of 456 at "), a.line_said("456 was computed from 2 values at ")], [marker_line("c/cuts_c.c", "CBYTE"); 2], "{mode} {build}: {}", a.text());
        }
    }
}

/// An entry of a table is that also where an instruction then cleared some of its bits, and what chose it is followed on.
#[test]
fn an_entry_that_lost_bits_is_one_of_its_table() {
    for (build, program) in BOTH_CUTS {
        // Nothing says that an entry is one number and not several members, so what the sum's result has of it is said with it.
        for (mode, value, marker) in [("slot", "16", "SLOT"), ("masked8", "8", "MASKED8")] {
            // The sum of a debug build had all of it.
            let from = if (mode, build) == ("slot", "debug") { "13" } else { "1, bits 3 to 63 of a longer value" };
            let Some(a) = explained(program, mode) else { return };
            let a = open(a, "13");
            let said = format!("retrace:   {value} was computed from {from}, an entry of a table in the code of cuts::{mode}, chosen by 1 (8 bytes at ");
            assert_eq!(a.text.iter().filter(|l| l.starts_with(&said) && l.ends_with(&format!("{CUTS}:{}", marker_line(CUTS, marker)))).count(), 1, "{mode} {build}: {}", a.text());
            assert_eq!(a.steps(), [format!("computed {value} from {}", from.split(',').next().unwrap()), "constant 1".into()], "{mode} {build}: {}", a.text());
        }
    }
}

/// Numbers that the program read from text (`retrace-guest/rs/parsed.rs`).
const PARSED: &str = "rs/parsed.rs";
const BOTH_PARSED: [(&str, &str); 2] = [("debug", retrace_guest::PARSED), ("optimised", retrace_guest::PARSED_O)];

/// What a mode says from the first statement of what a number was made of on, up to where the chase goes on in memory: an address is `0x`, and a line of the source its
/// marker.
fn made(a: &Answer) -> String {
    let source = |file: &str| std::fs::read_to_string(format!("{}/../retrace-guest/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let files = [PARSED, "c/parsed_c.c", "c/sums_c.c"].map(|file| (file, source(file)));
    let marker = |path: &str, line: usize| {
        let of = files.iter().find(|(file, _)| path.ends_with(file)).and_then(|(_, text)| text.lines().nth(line - 1)?.rsplit_once("// "));
        of.map_or(line.to_string(), |(_, marker)| marker.to_string())
    };
    let plain = |l: &String| {
        let l = l.strip_prefix("retrace:").unwrap().trim_start();
        let words = l.split_inclusive([' ', '(', ')', ',', ':']).map(|w| if w.starts_with("0x") { format!("0x{}", w.trim_start_matches(|c: char| c.is_ascii_alphanumeric())) } else { w.to_string() }).collect::<String>();
        match (words.split_once("/"), [".rs:", ".c:"].into_iter().find(|of| words.contains(of))) {
            (Some((before, path)), Some(of)) => {
                let (file, line) = path.rsplit_once(of).unwrap();
                let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
                format!("{before}{}{}", marker(&format!("{file}{}", of.trim_end_matches(':')), digits.parse().unwrap()), &line[digits.len()..])
            }
            _ => words,
        }
    };
    let starts = |l: &String| [" was computed from ", " was computed at ", " parsed from the text ", " is the low byte of "].iter().any(|w| l.contains(w));
    let goes_on = |l: &String| ["retrace:   last write", "retrace:   copied by", "retrace:   no earlier", "retrace:   ask: ", "retrace:   could not"].iter().any(|w| l.starts_with(w));
    a.text.iter().skip_while(|l| !starts(l)).take_while(|l| !goes_on(l)).filter(|l| !l.starts_with("retrace:     in ")).map(plain).collect::<Vec<_>>().join("\n")
}

/// `reads` of a member of a C bitfield, whose word can be named, or of another part of a word that is left open.
fn reads_a_member(args: &[&str], word: &str, said: &str) -> Vec<(&'static str, Answer)> {
    BOTH_PARSED.into_iter().filter_map(|(build, program)| {
        let a = open(explained_of(program, args)?, word);
        assert_eq!(made(&a), said, "{args:?} {build}: {}", a.text());
        Some((build, a))
    }).collect()
}

/// That a mode says these things in the two builds, and the answers.
fn reads(args: &[&str], said: [&str; 2]) -> Vec<(&'static str, Answer)> {
    BOTH_PARSED.into_iter().zip(said).filter_map(|((build, program), said)| {
        let a = explained_of(program, args)?;
        assert_eq!(made(&a), said, "{args:?} {build}: {}", a.text());
        Some((build, a))
    }).collect()
}

/// A number that a text spells is an input as that number, however it was read: by the library, by a loop of the program's, or one digit. The line is the first that did
/// something with it, and not that of the parser. The chase goes on into the text.
#[test]
fn a_number_that_was_parsed_from_text_is_the_input_and_not_its_characters() {
    for (args, said) in [
        (["eightfold", "30"], "240 was computed from 30, parsed from the text \"30\" (2 bytes at 0x), at EIGHTFOLD"),
        (["digit", "a3"], "240 was computed from 3, parsed from the text \"3\" (1 byte at 0x), at DIGITS"),
        // The parser has 3, -3, -30, 4 and -34, and never 34.
        (["below", "-34"], "-68 was computed from -34, parsed from the text \"-34\" (3 bytes at 0x), at BELOW"),
        (["twice", "10"], "20 was computed from 10, parsed from the text \"10\" (2 bytes at 0x), at TWICE"),
        (["minutes", "12:34"], "754 was computed from 2 values at MINUTES:\n12, parsed from the text \"12\" (2 bytes at 0x)\n34, parsed from the text \"34\" (2 bytes at 0x)"),
        // The first of them is there once more when it is added to 0, and is listed first all the same.
        (["total", "30 41 85"], "156 was computed from 3 values at TOTAL:\n30, parsed from the text \"30\" (2 bytes at 0x)\n41, parsed from the text \"41\" (2 bytes at 0x)\n85, parsed from the text \"85\" (2 bytes at 0x)"),
        (["clock", "12:34"], "754 was computed from 2 values at SUM:\n12, parsed from the text \"12\" (2 bytes at 0x)\n34, parsed from the text \"34\" (2 bytes at 0x)"),
    ] {
        for (build, a) in reads(&args, [said; 2]) {
            let step = &a.op["origin"]["steps"][0];
            for input in step["inputs"].as_array().unwrap() {
                let text = input["text"].as_str().unwrap_or_else(|| panic!("{args:?} {build}: no text: {step}"));
                assert_eq!((input["size"].as_u64(), input["value"].as_str().unwrap().trim_start_matches('0')), (Some(text.len() as u64), text.trim_start_matches('0')), "{args:?} {build}: {step}");
            }
            assert_eq!(a.text().contains("copied by parsed::read at "), step["inputs"].as_array().unwrap().len() == 1 && build == "debug", "{args:?} {build}: {}", a.text());
        }
    }
}

/// A value that is itself the parse says so as before, and one with a separator does too where the program read it digit by digit.
#[test]
fn a_value_that_a_text_spells_was_parsed_from_it() {
    let library = "parsed from the text \"201\" in core::num::<impl u32>::from_ascii_radix, called from parsed::number at NUMBER";
    reads(&["itself", "201"], [library, "parsed from the text \"201\" in parsed::number at NUMBER"]);
    reads(&["digits", "1,234"], ["parsed from the text \"1,234\" in parsed::digits at EACH"; 2]);
    for (_, a) in reads(&["comma"], ["parsed from the text \"1,234\" in parsed::digits at EACH"; 2]) { assert_eq!(a.steps(), ["parsed 1,234"], "{}", a.text()); }
}

/// The table that a parsed number chose from is the program's, whether it is a `static`, or a `const`, which a build without optimisation copies into the frame first.
#[test]
fn an_index_that_was_parsed_from_text_is_said_as_the_number() {
    for (args, said) in [
        (["rate", "2 3"], "105 was computed from 2 values at RATE:\n3, parsed from the text \"3\" (1 byte at 0x)\n35, an entry of a table in the code of parsed::rate, chosen by 2, parsed from the text \"2\" (1 byte at 0x)"),
        (["order", "2 3"], "240 was computed from 2 values at ORDER:\n3, parsed from the text \"3\" (1 byte at 0x)\n80, an entry of a table in the code of parsed::order, chosen by 2, parsed from the text \"2\" (1 byte at 0x)"),
        (["after", "2"], "81 was computed from 80, an entry of a table in the code of parsed::after, chosen by 2, parsed from the text \"2\" (1 byte at 0x), at AFTER"),
        // The mask at the end cleared some of the entry's bits, and nothing says that the code's entry is one number.
        (["rounded", "1"], "24 was computed from 3, bits 3 to 31 of a longer value, an entry of a table in the code of parsed::rounded, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at ROUNDED"),
        // 2 is what chose the entry, though the index is 1.
        (["before", "2"], "75 was computed from 25, an entry of a table in the code of parsed::before, chosen by 2, parsed from the text \"2\" (1 byte at 0x), at BEFORE"),
    ] {
        for (build, a) in reads_a_member(&args, "25", said) {
            let inputs = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap();
            let entry = inputs.last().unwrap();
            assert_eq!((&entry["table"], &entry["chosen_by"][0]["value"], &entry["chosen_by"][0]["text"]), (&json!(true), &json!(args[1][..1]), &json!(args[1][..1])), "{args:?} {build}: {entry}");
        }
    }
}

/// The number is compared with what the assert expected, and not its character, which is 51. The input was right, and the chase ends.
#[test]
fn a_parsed_number_that_the_assert_expected_ends_the_chase() {
    for (build, a) in reads(&["next", "3"], ["4 was computed from 3, the value the assert expected, parsed from the text \"3\" (1 byte at 0x), at NEXT"; 2]) {
        assert_eq!((a.steps().len(), a.text().contains("copied by")), (1, false), "{build}: {}", a.text());
    }
}

/// A number of which only a part went in is said with that part, and a cast after the parse does not change what was parsed.
#[test]
fn a_part_of_a_parsed_number_says_what_it_is_a_part_of() {
    // The mask left 3 of the 11 that the assert expected. In the optimised build the 23 is above that by then.
    let month = "3 was computed from 2 values at MONTH:\n3, bits 0 to 2 of 11, parsed from the text \"11\" (2 bytes at 0x)\n0, bits 5 to 7 of 23, parsed from the text \"23\" (2 bytes at 0x)";
    // Without optimisation the 3 is said to be bits of the 11 first, at MONTH, and then what the date was made of.
    for (build, a) in reads(&["month", "11 23"], [&month.replace("at MONTH", "at DATE"), month]) {
        assert!(build != "debug" || a.text.iter().any(|l| l.starts_with("retrace:   3 is bits 0 to 2 of 11, the value the assert expected, at ") && l.ends_with(&format!("parsed.rs:{}", marker_line(PARSED, "MONTH")))), "{}", a.text());
    }
    let cast = |parsed: &str| format!("parsed from the text \"300\" in {parsed} at NUMBER");
    for ((build, program), parsed) in BOTH_PARSED.into_iter().zip([cast("core::num::<impl u32>::from_ascii_radix, called from parsed::number"), cast("parsed::number")]) {
        let Some(a) = explained_of(program, &["cast", "300"]) else { return };
        // Nothing shows that `cast` made the byte, and not the function that it was handed to: the line is right where it is said, and no other one is. Version 0.5.2 didn't say it.
        let cut = ["44 is the low byte of 300\n", "44 is the low byte of 300 at CAST\n"].iter().any(|cut| made(&a).starts_with(cut));
        assert!(cut && made(&a).ends_with(&parsed), "{build}: {}", a.text());
    }
}

/// The program makes a number of two of a text, and what it multiplies with can be wrong: with a separator between them the two were said to be one, `34, parsed from the text "3,4"`.
#[test]
fn two_numbers_of_a_text_are_not_one_for_what_lies_between_them() {
    let two = |value: &str, at: &str, [a, b]: [&str; 2]| {
        let of = |n: &str| format!("{n}, parsed from the text {n:?} ({} byte{} at 0x)", n.len(), if n.len() == 1 { "" } else { "s" });
        format!("{value} was computed from 2 values at {at}:\n{}\n{}", of(a), of(b))
    };
    reads(&["cell", "3,4"], [&two("34", "CELL", ["3", "4"]); 2]);
    reads(&["millis", "12,345"], [&two("12345", "MILLIS", ["12", "345"]); 2]);
    let chosen = "chosen by 3, parsed from the text \"3\" (1 byte at 0x) and 4, parsed from the text \"4\" (1 byte at 0x)";
    reads(&["grid", "3,4"], [&format!("3102 was computed from 1034, an entry of a table in the code of parsed::grid, {chosen}, at GRID"); 2]);
}

/// 5000000000 does not fit into 32 bits, and what is left of it is 705032704, which the program calculated with: that number is said beside the text, and the two show what went
/// wrong. The text's number was said to be the program's, and where the value was the number itself, nothing was.
#[test]
fn a_number_that_went_over_its_register_is_shown_as_the_program_had_it() {
    for (_, a) in reads(&["wrapped", "5000000000"], ["parsed from the text \"5000000000\" in parsed::wrapped at WRAPPED"; 2]) {
        assert!(a.text().contains("value after: 705032704 ") && a.steps()[0] == "parsed 5000000000", "{}", a.text());
    }
    reads(&["wrappedtwice", "5000000000"], ["1410065408 was computed from 705032704, parsed from the text \"5000000000\" (10 bytes at 0x), at WRAPPED_TWICE"; 2]);
}

/// `n * 2` is a shift to the compiler, and what it dropped is what went wrong: 852516352, bits 0 to 30 of 3000000000, was nobody's number. In one byte the program had 144 of 400,
/// which times 10 is as good as even: 16, bits 0 to 6 of it, was said.
#[test]
fn a_product_that_was_too_large_is_said_with_all_of_what_was_multiplied() {
    reads(&["doubled", "3000000000"], ["1705032704 was computed from 3000000000, parsed from the text \"3000000000\" (10 bytes at 0x), at DOUBLED"; 2]);
    let narrow = "161 was computed from 2 values at NARROWED:\n144, the low byte of 400, parsed from the text \"400\" (3 bytes at 0x)\n0, parsed from the text \"0\" (1 byte at 0x)";
    // The optimised build has the number in a register of 32 bits, and cuts it at the end.
    reads(&["narrow", "4000"], [narrow, "161 was computed from 160, the low byte of 4000, parsed from the text \"4000\" (4 bytes at 0x), at NARROWED"]);
}

/// -5000000000 is -705032704 in an `i32`, which is said first. No instruction tells that it was no `u32` of 3589934592.
#[test]
fn a_number_below_0_that_was_cut_keeps_its_sign() {
    let text = "parsed from the text \"-5000000000\" (11 bytes at 0x)";
    // Optimised, `sub w0, w9, #1` is the cast too, and its register has all of the number.
    let of = [format!("-705032704 (3589934592 as u32), the low 4 bytes of -5000000000, {text}"), format!("-5000000000, {text}")];
    reads(&["halved", "-5000000000"], of.each_ref().map(|of| format!("-705032705 was computed from {of}, at HALVED")).each_ref().map(String::as_str));
    // The C build of the debug profile says the number that was cut, and not the 4 bytes of it in between.
    reads(&["belowc", "-5000000000"], [&of[1], &of[1]].map(|of| format!("-705032703 was computed from {of}, at BELOW_C")).each_ref().map(String::as_str));
}

/// The byte before the `-` is the allocator's own, an `M`, and the program never read it. In `5-3` it read the two one after the other, and there the `-` is no sign.
#[test]
fn a_sign_is_the_numbers_whatever_ends_before_it() {
    for (build, a) in reads(&["threefold"], ["-231 was computed from -77, parsed from the text \"-77\" (3 bytes at 0x), at THREE_OF"; 2]) {
        assert_eq!(a.steps().last().map(String::as_str), Some("constant -77"), "the number that was formatted is followed, {build}: {}", a.text());
    }
    reads(&["takenaway", "5-3"], ["-15 was computed from 3, parsed from the text \"3\" (1 byte at 0x), at TAKEN_AWAY"; 2]);
}

/// Every bit of the 7 is shifted out, which a mask did before the shift in the optimised build: 7 was listed there as if it had been calculated with.
#[test]
fn a_number_of_which_nothing_is_left_is_said_with_what_is_left() {
    let said = "768 was computed from 2 values at SHIFTED_OUT:\n3, the value the assert expected, parsed from the text \"3\" (1 byte at 0x)\n0, bits 8 to 15 of 7, parsed from the text \"7\" (1 byte at 0x)";
    reads(&["major", "3.7"], [said; 2]);
    // The only number of a step is said with all of it.
    reads(&["lowered", "6"], ["0 was computed from 6, parsed from the text \"6\" (1 byte at 0x), at LOWERED"; 2]);
}

/// Bits 0 to 5 of 291 are 35, which nobody had: 3 and 2 went in, with two bits between them.
#[test]
fn two_parts_of_a_number_are_said_as_the_number() {
    reads(&["apart", "291"], ["5 was computed from 291, parsed from the text \"291\" (3 bytes at 0x), at APART"; 2]);
}

/// The program had 13, and not the 1 that bits 3 to 31 of it are. An entry that a mask cleared bits of is still said with what chose it. That a number in memory was one is known where
/// the program parsed or calculated it, and not of one from a file or of a constant: `s->len << 3` of a bitfield whose `len` begins at bit 3 is the same mask.
#[test]
fn a_number_that_a_mask_rounded_is_said_with_all_of_it() {
    for (build, program) in BOTH_PARSED {
        for text in ["45", "9 5"] {
            let Some(a) = explained_of(program, &["downthere", text]) else { return };
            assert!(made(&a).starts_with("40 was computed from 45 at DN7"), "{build} {text}: {}", a.text());
        }
    }
    reads(&["sum_dn7", "file"], ["40 was computed from 5, bits 3 to 31 of a longer value, at DN7"; 2]);
    reads(&["lowered", "13"], ["8 was computed from 13, parsed from the text \"13\" (2 bytes at 0x), at LOWERED"; 2]);
    reads(&["raised", "13"], ["16 was computed from 13, parsed from the text \"13\" (2 bytes at 0x), at RAISED"; 2]);
    for (build, a) in reads_a_member(&["kept", "1"], "45", "40 was computed from 5, bits 3 to 31 of a longer value, an entry of an array in parsed::kept, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at CLEARED") {
        assert!(a.lines_of(PARSED).contains(&marker_line(PARSED, "KEPT")), "the entry is followed, {build}: {}", a.text());
    }
}

/// An array is its function's, and not the one's that reads it without a frame of its own. That the others of its entries are constants is not said: a comparison of anything else
/// was taken for that of the index, and the recording does not have an array's length.
#[test]
fn an_array_is_the_ones_that_filled_it() {
    for (mode, said) in [
        ("flagged", "27 was computed from 9, an entry of an array in parsed::flagged, chosen by 2 (8 bytes at 0x), at FLAGGED"),
        ("caller", "46 was computed from 45, an entry of an array in parsed::caller, chosen by 1 (8 bytes at 0x), at LEAF"),
    ] {
        let Some(a) = explained_of(retrace_guest::PARSED_O, &[mode]) else { return };
        assert_eq!(made(&a).lines().next(), Some(said), "{mode}: {}", a.text());
    }
}

/// The function that stored the entries was given the array: it is that one's whose frame it is in. That is known where it was filled before the last system call, too.
#[test]
fn an_array_that_another_function_filled_is_the_ones_that_has_it() {
    for (args, said) in [
        (["filled", "1"], "91 was computed from 90, an entry of an array in parsed::filled, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at FILLED_BY"),
        (["table", "2"], "135 was computed from 45, an entry of an array in parsed::table, chosen by 2, parsed from the text \"2\" (1 byte at 0x), at GOT"),
        (["scaled", "1"], "91 was computed from 90, an entry of an array in parsed::scaled, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at SCALE"),
        (["paused", "1"], "46 was computed from 45, an entry of an array in parsed::paused, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at PAUSED"),
    ] {
        reads(&args, [said; 2]);
    }
}

/// `of[b] += 1` with a 1 in the text counts to 1, and no digit was read: the 0 before is a number of its own, as is what a table has for a character that is not its digit. A
/// parser that looks each digit up did read them.
#[test]
fn a_count_of_a_character_is_not_parsed_from_it() {
    // The optimised build counts in the array of the caller, and neither function has it in its frame.
    let count = |of: &str| format!("1 was computed from 0, an entry of an array{of}, chosen by the byte 49 at 0x, at COUNTS");
    reads(&["counts", "a1b2"], [&count(" in parsed::counts"), &count("")]);
    reads(&["hist", "0123"], ["1 was computed from 0, an entry of an array in _hist, chosen by the byte 49 at 0x, at HIST"; 2]);
    reads(&["weighed", "1"], ["1 was computed from 0, an entry of a table in the code of parsed::weighed, chosen by the byte 49 at 0x, at WEIGHED"; 2]);
    reads(&["lookedup", "12"], ["parsed from the text \"12\" in parsed::looked_up at LOOKED_UP"; 2]);
}

/// Where no step has the number that a text spells, what is said is the byte: the text of `both` was used as a character too, `05` was not 5 but a sum, the optimiser put the
/// 48 into the address of a table, a letter is no digit, and a number of the program's that is 51 is no text.
#[test]
fn a_byte_of_a_number_that_no_step_has_is_said_to_be_a_byte() {
    reads(&["crossfoot", "05"], ["15 was computed from 2 values at THREEFOLD:\nthe byte 48 at 0x\nthe byte 53 at 0x"; 2]);
    reads(&["both", "30"], ["111 was computed from 2 values at BOTH:\nthe byte 48 at 0x\nthe byte 51 at 0x"; 2]);
    reads(&["folded", "3"], ["105 was computed from 35, an entry of a table in the code of parsed::folded, chosen by the byte 51 at 0x, at FOLDED"; 2]);
    reads(&["hex", "1f"], ["31 was computed from 2 values at HEX:\n1, parsed from the text \"1\" (1 byte at 0x)\nthe byte 102 at 0x"; 2]);
    for (build, program) in BOTH_PARSED {
        let Some(a) = explained_of(program, &["added"]) else { return };
        assert!(made(&a).starts_with("251 was computed from the byte 51 at 0x at ADDED"), "{build}: {}", a.text());
        assert_eq!(a.steps(), ["computed 251 from 51", "constant 51"], "{build}: {}", a.text());
    }
}

/// Eight characters that were copied as one word are no number: the bits of one of them are said to be that byte's.
#[test]
fn a_word_that_only_carried_text_is_not_named() {
    for (build, program) in BOTH_PARSED {
        let Some(a) = explained_of(program, &["carried", "200,100,"]) else { return };
        // The byte 49 was loaded with the seven others, so the 1 is a part of a longer value.
        assert_eq!(a.line_said("3 was computed in 4 bytes from 1, bits 0 to 3 of a longer value, at "), marker_line(PARSED, "CARRIED"), "{build}: {}", a.text());
    }
}

/// An index that a mask or a shift took out of a number is said with that number, which is what lies in memory and what the chase goes on with.
#[test]
fn an_index_that_was_cut_says_what_it_is_a_part_of() {
    for (mode, entry, index, bits, of) in [("masked", "48 was computed from 16", "5", [0, 2], "13"), ("nibble", "69 was computed from 23", "3", [4, 7], "51")] {
        for (build, program) in BOTH_PARSED {
            let Some(a) = explained_of(program, &[mode]) else { return };
            // The number is a constant of the code, which can as well be a struct: it needn't be named.
            let a = open(a, of);
            let said = format!("{entry}, an entry of a table in the code of parsed::{mode}, chosen by {index}, bits {} to {} of a longer value (1 byte at 0x), at {}", bits[0], bits[1], mode.to_uppercase());
            assert_eq!(made(&a).lines().next(), Some(said.as_str()), "{mode} {build}: {}", a.text());
            let by = &a.op["origin"]["steps"][0]["inputs"][0]["chosen_by"][0];
            assert_eq!((&by["value"], &by["bits"]), (&json!(index), &json!(bits)), "{mode} {build}: {by}");
            let named = by["of"]["value"] == json!(of);
            assert!(named || by["of"]["value"].is_null(), "{mode} {build}: {by}");
            // The store left the number. Where that is not named, the index is said to be the same bits of what was stored.
            let left = if by["of"]["value"].is_null() { format!("value after: {index} in bits {} to {} (", bits[0], bits[1]) } else { format!("value after: {of} (") };
            assert!(a.text().contains(&left), "{mode} {build}: {left}: {}", a.text());
            assert_eq!(a.steps()[1..], [format!("constant {}", if named { of } else { index })], "{mode} {build}: {}", a.text());
        }
    }
    reads(&["ringed", "13"], ["75 was computed from 25, an entry of a table in the code of parsed::ringed, chosen by 1, bits 0 to 1 of 13, parsed from the text \"13\" (2 bytes at 0x), at RINGED"; 2]);
}

/// What chose an entry is only named where the entry's address is the table's and so many times that: here it is some bits of a product. The chase ends there.
#[test]
fn an_index_that_was_calculated_is_not_said_to_be_what_it_was_made_of() {
    for (build, a) in reads(&["scattered"], ["75 was computed from 25, an entry of a table in the code of parsed::scattered that a value in memory chose, at SCATTERED"; 2]) {
        let entry = &a.op["origin"]["steps"][0]["inputs"][0];
        assert_eq!((&entry["chosen_by"], &entry["chosen_by_memory"], a.steps().len()), (&json!([]), &json!(true), 1), "{build}: {}", a.text());
    }
}

/// An array that the function fills itself: where the entry is a constant of its own the index is followed, and one that it was given is what can be wrong.
#[test]
fn an_entry_of_an_array_in_the_frame_says_what_chose_it() {
    let chosen = |by: &str| format!("chosen by {by}, parsed from the text \"{by}\" (1 byte at 0x)");
    // The optimised build has the array in its data.
    for (build, a) in reads(&["own", "1"], [&format!("33 was computed from 11, an entry of an array in parsed::own, {}, at OWN", chosen("1")), &format!("33 was computed from 11, an entry of a table in the code of parsed::own, {}, at OWN", chosen("1"))]) {
        assert!(!a.steps().iter().any(|step| step.starts_with("constant ")), "the index is followed, {build}: {}", a.text());
    }
    for (by, all, entry) in [("1", "120", "40"), ("2", "27", "9")] {
        let said = format!("{all} was computed from 2 values at CHOSEN:\n3, parsed from the text \"3\" (1 byte at 0x)\n{entry}, an entry of an array in parsed::among, {}", chosen(by));
        for (build, a) in reads(&["among", &format!("{by} 3")], [&said; 2]) {
            let entry = &a.op["origin"]["steps"][0]["inputs"][1];
            assert_eq!((&entry["array"], &entry["function"], &entry["table"]), (&json!(true), &json!("parsed::among"), &Value::Null), "{by} {build}: {entry}");
        }
    }
    for (build, a) in reads(&["picked", "1"], [&format!("41 was computed from 40, an entry of an array in parsed::picked, {}, at PICKED", chosen("1")); 2]) {
        assert!(a.lines_of(PARSED).contains(&marker_line(PARSED, "FILLED")), "{build}: {}", a.text());
        assert_eq!(a.steps().last().map(String::as_str), Some("constant 40"), "{build}: {}", a.text());
    }
    for (build, a) in reads(&["given", "1"], [&format!("41 was computed from 40, an entry of an array in parsed::given, {}, at TAKEN", chosen("1")); 2]) {
        assert_eq!(a.steps().last().map(String::as_str), Some("constant 40"), "{build}: {}", a.text());
    }
    // A number of a struct that the code has is no entry of anything.
    reads(&["sized", "3"], ["123 was computed from 3, parsed from the text \"3\" (1 byte at 0x), and constants in the code, at SIZED"; 2]);
}

/// The steps that are looked at can begin in the middle of a number that the program reads digit by digit. They are made longer then, and all of the number is asked for again: no text is said that is only
/// a part of one, as `"480"` and `"7"` of 4807. They are made longer once: where a number begins even further back, a part of it can still be said as if it were all (docs: a known limit).
/// The rounds are those of a sweep over 112 to 400 at which a part was said before. They depend on how many instructions the program runs, so look for new ones where `edge` or what it calls has changed.
#[test]
fn a_number_whose_first_digits_were_read_before_the_window_is_not_said_in_parts() {
    for (mode, all) in [("edge", ["180", "352", "357", "363"]), ("edgeparse", ["178", "362", "364", "367"])] {
        for rounds in all {
            let Some(a) = explained_of(retrace_guest::PARSED, &[mode, "45 3 4807", rounds]) else { return };
            assert!(a.text().contains("4942 was computed from "), "{mode} {rounds}: {}", a.text());
            for l in &a.text {
                let Some((_, said)) = l.split_once("from the text \"") else { continue };
                assert!(["45", "3", "4807"].contains(&said.split('"').next().unwrap()), "{mode} {rounds}: {}", a.text());
            }
        }
    }
}

/// Text that the code has is read like any other, and beside its numbers the code's others are listed, as there is nothing else. An optimised build has no such list, and
/// neither build has one of characters. Where a comparison chose among the numbers, only the line is said.
#[test]
fn a_number_of_a_text_in_the_code_is_listed_in_a_build_without_optimisation() {
    let computed = |value: &str, at: &str| format!("{value} was computed at {at}");
    for (mode, listed, optimised) in [
        ("version", "768 was computed from 2 values at MAJOR:\n3, the value the assert expected, parsed from the text \"3\" (1 byte at 0x)\n0, bits 8 to 31 of 7, parsed from the text \"7\" (1 byte at 0x)".to_string(), computed("768", "MAJOR")),
        ("hours", "754 was computed from 3 values at SUM:\n12, parsed from the text \"12\" (2 bytes at 0x)\n34, parsed from the text \"34\" (2 bytes at 0x)\n60, a constant in the code of parsed::clock at CLOCK".to_string(), computed("754", "SUM")),
        ("dozen", "96 was computed from 2 values at EIGHTFOLD:\n12, parsed from the text \"12\" (2 bytes at 0x)\n8, a constant in the code of parsed::eightfold at EIGHTFOLD".to_string(), computed("96", "EIGHTFOLD")),
        ("color", "31 was computed from numbers in a text of the code at HEX".to_string(), computed("31", "HEX")),
        ("sum", computed("15", "THREEFOLD"), computed("15", "THREEFOLD")),
    ] { reads(&[mode], [&listed, &optimised]); }
    // A letter that a function was given is no text, and the list is where the wrong 25 shows.
    let Some(a) = explained_of(retrace_guest::PARSED, &["letter"]) else { return };
    let of = |n: u32, function: &str| format!("{n}, a constant in the code of parsed::{function}");
    // Where the instruction holds the number, the line that wrote it follows.
    let at = |n: u32, function: &str, line: &str| format!("{} at {line}", of(n, function));
    assert_eq!(made(&a), format!("99 was computed from 3 values at LETTER:\n{}\n{}\n{}", of(121, "main"), of(3, "main"), at(25, "letter", "LETTER")), "{}", a.text());
    // And 50 less 48 is no digit of one.
    let Some(a) = explained_of(retrace_guest::PARSED, &["less"]) else { return };
    assert_eq!(made(&a), format!("2 was computed from 2 values at LESS:\n{}\n{}", at(50, "main", "LESSFROM"), at(48, "main", "LESSFROM")), "{}", a.text());
    // What chose an entry is said of such a number too.
    let entry = |n: u32| format!("{n}, an entry of a table in the code of parsed::plan, chosen by 1, parsed from the text \"1\" (1 byte at 0x)");
    let Some(a) = explained_of(retrace_guest::PARSED, &["plan"]) else { return };
    assert_eq!(made(&a), format!("298 was computed from 3 values at PLAN:\n{}\n{}\n4, a constant in the code of parsed::main at PLANFOUR", entry(250), entry(12)), "{}", a.text());
}

/// A shift to the left that pushes bits out of its register had all of the number, and so had a product in fewer bits than the register has. Where the register still had them, and
/// for a mask, the part is said.
#[test]
fn a_shift_that_lost_bits_had_the_whole_number_and_one_that_lost_none_a_part() {
    let of = |n: u32| format!("{n}, parsed from the text \"{n}\" ({} byte{} at 0x)", n.to_string().len(), if n > 9 { "s" } else { "" });
    let green = "76 was computed from 2 values at GREEN:\n4, bits 0 to 3 of 100, parsed from the text \"100\" (3 bytes at 0x)\n12, bits 4 to 11 of 200, parsed from the text \"200\" (3 bytes at 0x)";
    let in_a_register = "76 is the low byte of 42572, cut before or when GREEN ran\n42572 was computed from 3 values at GREEN:\n10, parsed from the text \"10\" (2 bytes at 0x)\n100, parsed from the text \"100\" (3 bytes at 0x)\n12, bits 4 to 31 of 200, parsed from the text \"200\" (3 bytes at 0x)";
    reads(&["green", "10 100 200"], [in_a_register, green]);
    reads(&["hash", "1000000000 77"], [&format!("1935229005 was computed from 2 values at HASH:\n{}\n{}", of(1_000_000_000), of(77)); 2]);
    reads(&["low7", "200"], ["73 was computed from 72, bits 0 to 6 of 200, parsed from the text \"200\" (3 bytes at 0x), at LOW7"; 2]);
    // The product is one in 4 bytes, of which 1 was stored. The optimiser drops the mask of the second, whose 800 the program never had, so there the longer number isn't said.
    let masked = "72, bits 0 to 6 of 200, parsed from the text \"200\" (3 bytes at 0x)".to_string();
    for (mode, byte, longer, from, by, marker) in [("double8", "144", "400", of(200), "double8", "DOUBLE8"), ("maskdouble", "32", "288", masked, "mask_double", "MASK_DOUBLE")] {
        for (build, program) in BOTH_PARSED {
            let Some(a) = explained_of(program, &[mode, "200"]) else { return };
            assert!(!a.says_number("800"), "{mode} {build}: {}", a.text());
            if build == "debug" {
                assert_eq!(made(&a), format!("{byte} is the low byte of {longer}\n{longer} was computed from {from}, at {marker}"), "{mode}: {}", a.text());
            } else {
                let said = format!("retrace:   {byte} is the low byte of a longer value, computed in parsed::{by} at ");
                assert!(a.text.iter().any(|l| l.starts_with(&said) && l.contains(&format!("parsed.rs:{} on thread ", marker_line(PARSED, marker)))), "{mode}: {}", a.text());
            }
        }
    }
}

/// The same of a number in memory that the program calculated.
#[test]
fn a_shift_that_lost_bits_had_all_of_a_number_in_memory() {
    reads(&["doublethere", "3000000000"], ["1705032704 was computed from 3000000000 (-1294967296 as i32) at DOUBLE_THERE"; 2]);
    // Of one that was cut before the shift, what the cut left, whether the shift lost a 1 or a 0.
    reads(&["cutthere", "5000000000"], ["1410065408 was computed from 705032704, the low 4 bytes of 5000000000, at CUT_THERE"; 2]);
    reads(&["cutthere", "7000000000"], ["1115098112 was computed from 2705032704 (-1589934592 as i32), the low 4 bytes of 7000000000, at CUT_THERE"; 2]);
    // Optimised code leaves out the mask, and has 800 of 200 in its register, which nobody had. 288 of 72 times 4 is what didn't fit.
    for (build, program) in BOTH_PARSED {
        let Some(a) = explained_of(program, &["maskthere", "200"]) else { return };
        assert!(!a.says_number("800") && a.lines_of(PARSED).contains(&marker_line(PARSED, "MASK_THERE")), "{build}: {}", a.text());
        if build == "debug" { assert!(a.text().contains("retrace:   32 was computed from 72, bits 0 to 6 of 200, at "), "{}", a.text()); }
    }
    // An entry of a constant table can be two members of a bitfield (`segat`), so the part is said, and what it is a part of.
    // A debug build had all of it for the product, whichever sign it is said with.
    let entry = |from: &str| format!("1705032704 was computed from {from}, an entry of a table in the code of parsed::double_entry, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at DOUBLE_ENTRY");
    for ((build, program), from) in BOTH_PARSED.into_iter().zip(["3000000000", "852516352, bits 0 to 30 of a longer value"]) {
        let Some(a) = explained_of(program, &["doubleentry", "1"]) else { return };
        let a = open(a, "3000000000");
        assert_eq!(made(&a).replacen(" (-1294967296 as i32)", "", 1), entry(from), "{build}: {}", a.text());
    }
}

/// Members of a C bitfield lie in one word, and a shift that pushes one out has the other. The program never had the word as a number, whether the code wrote it, a file had it, or
/// it is an entry of a table. The compiler takes a member out by an instruction of its own only where the shift doesn't do that.
#[test]
fn a_member_of_a_c_bitfield_is_not_the_word_that_a_shift_moved() {
    for from in ["code", "file"] {
        for (mode, said) in [("segkey", "314572807 was computed from 300, bits 0 to 11 of a longer value, at SEGKEY"), ("segtop", "314572800 was computed from 300, bits 0 to 11 of a longer value, at SEGTOP"),
                             ("segshort", "4800 was computed from 300, bits 0 to 11 of a longer value, at SEGSHORT")] {
            reads_a_member(&[mode, from], "4096012588", said);
        }
    }
    reads_a_member(&["segat", "1"], "4096012588", "314572807 was computed from 300, bits 0 to 11 of a longer value, an entry of a table in the code of _segat, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at SEGAT");
}

/// The same where a sum or a product had the word. That can be a number of 4 bytes of which the program wants the rest, so only one that the program calculated itself is said to be it.
#[test]
fn a_member_of_a_c_bitfield_is_not_the_word_that_a_sum_had() {
    let next = "301 was computed from 300, bits 0 to 11 of a longer value, at SEGNEXT";
    for (mode, said) in [("segsum", "314572807 was computed from 300, bits 0 to 11 of a longer value, at SEGSUM"), ("segnext", next)] {
        for from in ["code", "file"] { reads_a_member(&[mode, from], "4096012588", said); }
    }
    reads_a_member(&["seglonger", "file"], "4096012588", "1000004 was computed from 1000003, bits 12 to 31 of a longer value, at SEGLONGER");
    reads_a_member(&["segplace", "file"], "4096012588", "4096012288 was computed from 1000003, bits 12 to 31 of a longer value, at SEGPLACE");
    // Two words in one sum, and a mask for the member: copied together by one load of 8 bytes, and each by itself. Neither word is a number, whichever comes first.
    for (build, program) in BOTH_PARSED {
        for mode in ["pagesum", "secondsum", "pagesumk"] {
            let Some(a) = explained_of(program, &[mode, "file"]) else { return };
            let said = made(&a);
            assert!(said.starts_with("4096327680 was computed from 2 values at PAGESUM:\n") && ["1000003", "77"].iter().all(|n| said.contains(&format!("\n{n} ("))), "{mode} {build}: {}", a.text());
            assert!(!["4096012588", "315401"].iter().any(|word| said.contains(&format!("\n{word} ("))), "{mode} {build}: {}", a.text());
        }
    }
    reads(&["ahead", "file"], ["13 was computed from 12, bits 0 to 3 of a longer value, at AHEAD"; 2]);
    reads(&["ahead", "300"], ["13 was computed from 300 at AHEAD"; 2]);
}

/// Sums and products that a mask, a shift or a division cuts, of numbers and of members of a bitfield, from a file: nothing says there that a word is one number. So where bits of it were lost,
/// what is left is said to be a part, `5, bits 3 to 31 of a longer value`, and the word isn't named: 4096012588 is an `id` and a `len`. A debug build takes a member out before it calculates, and what it calculated with is the number. A real align-up, `(n + 7) & !7`, needs the bits that the mask clears, and has all of the number.
/// Of two members in one sum neither is the word.
#[test]
fn a_sum_that_was_cut_names_the_word_only_where_all_of_it_was_used() {
    let two = |n: &str, [a, b]: [&str; 2], at: &str| format!("{n} was computed from 2 values at {at}:\n{a}\n{b}");
    let of = |n: u32| format!("{n} (4 bytes at 0x)");
    let one = |n: &str, from: &str, at: &str| format!("{n} was computed from {from}{} at {at}", if from.contains(", ") { "," } else { "" });
    let len = "1000003, bits 12 to 31 of a longer value";
    let (len_at, id_at) = ("1000003 (3 bytes at 0x), bits 12 to 31 of a longer value", "300 (2 bytes at 0x), bits 0 to 11 of a longer value");
    let (by3, by4, page) = ("5, bits 3 to 31 of a longer value", "2, bits 4 to 31 of a longer value", "17, bits 12 to 31 of a longer value");
    // The number, and what it was computed from in the two builds. Optimised, the 45 that was read with its 4 bytes can be said with a doubt.
    let doubted = "45, which may be part of a longer value";
    let doubts = ["up7", "by15", "dn1", "selfs", "mul3", "mul24", "neg", "neg3", "two", "shl"];
    for (mode, n, [debug, optimised]) in [
        ("up7", "48", ["45"; 2]), ("up8", "48", ["45", by3]), ("up16", "48", ["45", by4]), ("by15", "3", ["45"; 2]), ("by8", "6", ["45", by3]), ("dn1", "40", ["45"; 2]),
        ("dn8", "32", ["45", by3]), ("dbl", "88", ["45", "11, bits 2 to 30 of a longer value"]), ("selfs", "48", ["45"; 2]), ("mul3", "16", ["45"; 2]), ("mul24", "67", ["45"; 2]),
        ("neg", "4294967248", ["45"; 2]), ("neg3", "536870906", ["45"; 2]), ("xor", "6", [by3; 2]), ("pgup", "18", ["70021"; 2]), ("pgnx", "18", ["70021", page]), ("pgmk", "73728", ["70021", page]),
        ("two", "60", ["45"; 2]), ("shl", "92", ["45"; 2]), ("hi", "1", ["70021"; 2]), ("len1", "1000004", [len; 2]), ("lenm", "1000010", [len; 2]), ("lend", "1000002", [len; 2]),
        ("len3", "3000009", [len; 2]), ("lens", "4096016384", [len; 2]), ("lenand", "1000000", [len; 2]), ("len8", "1000008", [len; 2]), ("halfu", "500002", [len; 2]),
        ("lenpp", "4096016384", [len; 2]),
    ] {
        let optimised = if doubts.contains(&mode) { doubted } else { optimised };
        let said = [debug, optimised].map(|from| one(n, from, &mode.to_uppercase()));
        reads(&[&format!("sum_{mode}"), "file"], [&said[0], &said[1]]);
    }
    for (mode, n, a, b) in [("upm7", "48", 45, 7), ("upm8", "48", 45, 8), ("shm7", "6", 45, 7), ("shm8", "6", 45, 8), ("mmn", "952", 1000, 45), ("sub", "40", 45, 7), ("add0", "40", 45, 0), ("avg", "26", 45, 7)] {
        let doubt = |n: u32| format!("{}, which may be part of a longer value", of(n));
        // The first of a sum, and in two of them the second.
        let first = if mode == "mmn" { [of(a), doubt(b)] } else { [doubt(a), if matches!(mode, "upm8" | "shm8") { doubt(b) } else { of(b) }] };
        let said = [[of(a), of(b)], first].map(|[a, b]| two(n, [&a, &b], &mode.to_uppercase()));
        reads(&[&format!("sum_{mode}"), "file"], [&said[0], &said[1]]);
    }
    for (mode, n) in [("lenid", "1000303"), ("lenby", "1000308")] {
        let said = [[len_at, id_at], [id_at, len_at]].map(|of| two(n, of, &mode.to_uppercase()));
        reads(&[&format!("sum_{mode}"), "file"], [&said[0], &said[1]]);
    }
    // One shift takes half of the member out where the code is optimised, and 45 + 45 + 1 halved is the 45 that was read.
    for (build, a) in reads(&["sum_half", "file"], [&one("500001", len, "HALF"), ""]) {
        assert!(build == "debug" || a.text().contains("retrace:   500001 is bits 13 to 31 of a longer value at "), "{build}: {}", a.text());
    }
    reads(&["sum_carry", "file"], [""; 2]);
}

/// Of a word that optimised code calculated with, moved or masked as it was, nobody had the number: the sum of two words that was kept over a system call, a short struct that was kept
/// there in 8 bytes, and a member that a mask leaves in its place.
#[test]
fn a_word_that_optimised_code_only_handed_on_is_no_number() {
    for from in ["file", "code"] {
        for (build, program) in BOTH_PARSED {
            let sum = if build == "debug" { "324009984 was computed from 309 at IDSUM" } else { "324009984 was computed from 309, bits 0 to 11 of a longer value, at IDSUM" };
            for (mode, said, words) in [("sum_idsum", sum, &["4096327989", "4096012588", "315401"][..]), ("sum_px27", "1207959552 was computed from 9, bits 0 to 4 of a longer value, at ", &["44393"][..]),
                                        ("sum_len3up", "8000024 was computed from 1000003, bits 3 to 31 of ", &["8000029"][..])] {
                let Some(a) = explained_of(program, &[mode, from]) else { return };
                let a = match mode { "sum_idsum" => open(a, "4096327989"), "sum_px27" => open(a, "44393"), _ => a };
                // Optimised, the answer may also say no more than that it was computed from 309, at the same line.
                assert!(made(&a).starts_with(said) || (mode, build) == ("sum_idsum", "optimised") && made(&a).starts_with("324009984 was computed from 309 at IDSUM"), "{mode} {from} {build}: {}", a.text());
                for word in words { for as_number in [format!("computed from {word}"), format!("  {word} ("), format!(" {word} was computed")] { assert!(!a.text().contains(&as_number), "{mode} {from} {build}: {as_number}: {}", a.text()); } }
            }
        }
    }
}

/// Nor is it one where the program put the members together itself, cleared or counted up one of them, kept them in a register over a system call or turned the bytes of a header, and the
/// shift can lose bits of the member as well. A number that was calculated stays whole (`doublethere`), and so does one below 0 that was parsed.
#[test]
fn a_word_of_members_that_the_program_put_together_is_no_number() {
    reads_a_member(&["segshift", "300 1000003"], "4096012588", "1258291200 was computed from 300, bits 0 to 9 of a longer value, at SEGSHIFT");
    reads_a_member(&["red", "9 43"], "44393 (-21143 as i16)", "32 was computed from 1, bits 0 to 2 of a longer value, at RED");
    reads_a_member(&["pxkeep", "9 43"], "44393", "32 was computed from 1, bits 0 to 2 of a longer value, at RED");
    reads_a_member(&["lastclear", "file"], "184320300", "314572807 was computed from 300, bits 0 to 11 of a longer value, at SEGKEY");
    reads_a_member(&["idclear", "file"], "2331803648", "737280000 was computed from 45000, bits 12 to 29 of a longer value, at LENUP");
    reads_a_member(&["segadd", "file"], "4096327980", "314572807 was computed from 300, bits 0 to 11 of a longer value, at SEGKEY");
    reads_a_member(&["segturn", "file"], "4096012588", "314572807 was computed from 300, bits 0 to 11 of a longer value, at SEGKEY");
    reads_a_member(&["segsigned", "file"], "-212", "-222298112 was computed from 3884, bits 0 to 11 of a longer value, at SEGSIGNED");
    reads(&["twicethere", "-2"], ["-4 was computed from -2 (4294967294 as u32) at DOUBLE_THERE"; 2]);
}

/// One instruction shifts and cuts. To 8, 16 or 32 bits that is a product of a number of as many, and not of the bits that the product had room for.
#[test]
fn a_product_in_one_byte_is_of_the_whole_byte() {
    reads(&["u8dbl", "456"], ["144 was computed from 200, the low byte of 456, parsed from the text \"456\" (3 bytes at 0x), at U8DBL"; 2]);
    reads(&["u16dblinc", "61051"], ["56567 was computed from 61051, parsed from the text \"61051\" (5 bytes at 0x), at U16DBLINC"; 2]);
    // Of the debug build, what else it says of the 145 is the ignored row below.
    for ((build, program), said) in BOTH_PARSED.into_iter().zip(["145 was computed from 200 at SETLOWEST", "145 was computed from 200 (-56 as i8) at SETLOWEST"]) {
        let Some(a) = explained_of(program, &["setlowest", "456"]) else { return };
        if build == "debug" { assert!(made(&a).lines().any(|l| l == said) && a.text().contains("parsed from the text \"456\""), "{build}: {}", a.text()); }
        else { assert_eq!(made(&a), said, "{build}: {}", a.text()); }
    }
    // But for a member that is put beside another by it, and an index that it scales.
    reads(&["nibbles", "44 3"], ["195 was computed from 2 values at NIBBLES:\n12, bits 0 to 3 of 44, parsed from the text \"44\" (2 bytes at 0x)\n3, parsed from the text \"3\" (1 byte at 0x)"; 2]);
    reads(&["packed", "file"], ["195 was computed from 2 values at PACKED:\n12 (1 byte at 0x), bits 0 to 3 of a longer value\n3 (1 byte at 0x)"; 2]);
    reads(&["ring", "200"], ["135 was computed in 4 bytes from 45, an entry of a table in the code of _ring, chosen by 8, bits 0 to 4 of 200, parsed from the text \"200\" (3 bytes at 0x), at RING"; 2]);
}

#[test]
#[ignore = "without optimisation the 145 is said to be the low byte of 401, a number the program never had: 200 * 2 | 1 in a u8"]
fn a_byte_that_had_its_lowest_bit_set_is_not_said_to_be_part_of_a_longer_number() {
    let Some(a) = explained_of(BOTH_PARSED[0].1, &["setlowest", "456"]) else { return };
    assert!(!a.text().contains(" of 401"), "{}", a.text());
}

/// A mask that cleared the bits beside a field took none of the field's: that is a part of the number, and the chase goes on to the text.
#[test]
fn a_field_beside_bits_that_a_mask_cleared_is_a_part_of_the_number() {
    // The 4663 is bits 4 to 15 of the 4660 with a 7 beside them: whether it is named is left open. The optimised build has no line for the 291, and `number`, which parsed the 4660, took nothing out of it.
    for (build, a) in reads_a_member(&["head", "4660"], "4663", "292 was computed from 291, bits 4 to 31 of a longer value, at HEAD") {
        let line = |l: &str| a.text().contains(l);
        assert!(line("291 is bits 4 to ") && line(" of 4660") && !line(" of 4660 in ") && line("parsed from the text \"4660\"") && !line("could not follow"), "{build}: {}", a.text());
        assert!(a.lines_of(PARSED).contains(&marker_line(PARSED, "PUT_HEAD")), "{build}: {}", a.text());
    }
}

/// An entry of an array in a frame that was calculated with is said, and where a mask then cleared bits of the sum, by those that are left if the code is optimised. That the assert expected as many as those are
/// is chance: it is not said, and the chase goes on to the line that filled the array.
#[test]
fn an_entry_of_an_array_that_was_added_to_is_said_with_all_of_it() {
    let said = |from: &str| format!("48 was computed from {from}, an entry of an array in parsed::lifted, chosen by 1, parsed from the text \"1\" (1 byte at 0x), at LIFTED");
    for ((build, program), from) in BOTH_PARSED.into_iter().zip(["45", "5, bits 3 to 31 of a longer value"]) {
        let Some(a) = explained_of(program, &["lifted", "1"]) else { return };
        let a = open(a, "45");
        assert_eq!(made(&a), said(from), "{build}: {}", a.text());
        assert!(a.lines_of(PARSED).contains(&marker_line(PARSED, "LIFTED_OF")), "the entry is followed, {build}: {}", a.text());
        assert!(!a.text().contains("the value the assert expected"), "{build}: {}", a.text());
    }
    // A number that the mask left as it was is no part, and is the answer.
    for (build, a) in reads(&["nextin12", "file"], ["201 was computed from 200, the value the assert expected, at NEXTIN12"; 2]) {
        assert_eq!(a.steps(), ["computed 201 from 200"], "{build}: {}", a.text());
    }
}

/// Whether a number that was cut has a sign is the instruction's to say, or the zeros above it. Where nothing does, and it would be below 0, both are said.
#[test]
fn a_number_that_a_cut_can_make_negative_is_said_both_ways() {
    reads(&["cutbelow", "456"], ["-55 was computed from -56, the low byte of 456, parsed from the text \"456\" (3 bytes at 0x), at CUT_BELOW"; 2]);
    reads(&["cutabove", "456"], ["201 was computed from 200, the low byte of 456, parsed from the text \"456\" (3 bytes at 0x), at CUT_ABOVE"; 2]);
    // Optimised, the product is of the whole registers, and only the shift after it cuts.
    let halves = ["200 (-56 as i8), the low byte of 456", "456"].map(|of| format!("100 was computed from 2 values at HALVES:\n{of}, parsed from the text \"456\" (3 bytes at 0x)\n1, parsed from the text \"1\" (1 byte at 0x)"));
    reads(&["halves", "456 1"], halves.each_ref().map(String::as_str));
    reads(&["cutbelow", "300"], ["45 was computed from 44, the low byte of 300, parsed from the text \"300\" (3 bytes at 0x), at CUT_BELOW"; 2]);
}

/// A number of a text has the sign that the text gives it, also where parts of it are taken out: 3232235777 is never an `i32` below 0, and both lines that took a part of it are said.
/// This needs 45,300,000 steps back, more than `explain` goes (docs: a known limit), so the row has a limit of its own.
#[test]
fn the_parts_of_a_number_of_a_text_are_of_the_number_that_the_text_spells() {
    let Some((a, _)) = explained_with(retrace_guest::PARSED, &["hostpart", "3232235777"], &[("RETRACE_EXPLAIN_BACK", "50000000")]) else { return };
    assert!(a.text().contains("parsed from the text \"3232235777\"") && !a.text().contains("-1062731519"), "{}", a.text());
    assert_eq!(["168 is the low byte of 49320 at ", "168 is bits 16 to 23 of 3232235777 at "].map(|said| a.line_said(said)), ["HOST_PART", "HOST_UPPER"].map(|marker| marker_line(PARSED, marker)), "{}", a.text());
}

/// The same of optimised code, where one instruction takes the byte out of a register that holds the number in its upper half.
#[test]
#[ignore = "168 is said to be bits 48 to 55 of a longer value, and what that value holds is not followed: 168 may have been a number of its own in it"]
fn the_part_of_a_number_in_the_upper_half_of_a_register_is_of_the_number_that_the_text_spells() {
    let Some(a) = explained_of(retrace_guest::PARSED_O, &["hostpart", "3232235777"]) else { return };
    assert!(a.text().contains("parsed from the text \"3232235777\"") && !a.text().contains("-1062731519"), "{}", a.text());
}

/// Optimised code calculates a sum of two `u64` in 4 bytes where only those are kept, and the line of the sum has made the kept number: the sentence says in how many bytes.
#[test]
fn a_sum_in_4_bytes_of_numbers_of_8_is_said_to_be_in_4() {
    for mode in ["at once", "later"] {
        let Some(a) = explained(retrace_guest::KEPT4_O, mode) else { return };
        assert!(a.text().contains("3487918203 was computed in 4 bytes from 2 values at "), "{mode}: {}", a.text());
        assert_eq!(a.line_said("3487918203 was computed in 4 bytes from 2 values at "), marker_line("rs/kept4.rs", "MADE32"), "{mode}: {}", a.text());
        assert!(a.says_number("1700000000") && a.says_number("123"), "{mode}: {}", a.text());
    }
}

/// The digits of a number that the program wrote as text can come from a table of digits. What chose them there is no constant of the code.
#[test]
fn a_number_that_the_program_wrote_as_text_is_no_constant() {
    reads(&["written"], ["80 was computed from 40, parsed from the text \"40\" (2 bytes at 0x), at WRITTEN"; 2]);
}

/// A mask in a function that was given the number whole is the cut, and its line is said. One of a `u8` that a function was given is not.
#[test]
fn the_line_of_a_cut_is_said_where_a_function_that_was_given_the_number_whole_masked_it() {
    let Some(a) = explained(retrace_guest::CUTLINE_O, "minus16") else { return };
    let said = "could not follow it further: 212 was cut from a longer value at ";
    assert_eq!(a.line_said(said), marker_line("rs/cutline.rs", "LOWCUT"), "{}", a.text());
    let Some(a) = explained(retrace_guest::CUTLINE_O, "wide") else { return };
    assert!(!a.text().contains("was cut from a longer value"), "{}", a.text());
}

/// What a number of the code's own text was divided by is listed beside it, and so is what was shifted by such a number.
#[test]
fn a_number_of_the_codes_text_is_listed_with_what_it_was_divided_by() {
    let listed = "12 was computed from 2 values at SEVENTH:\n84, parsed from the text \"84\" (2 bytes at 0x)\n7, a constant in the code of parsed::seventh at SEVENTH";
    reads(&["seventh"], [listed, "12 was computed from numbers in a text of the code at SEVENTH"]);
    let shifted = "8 was computed from 2 values at SHIFTED:\n3, parsed from the text \"3\" (1 byte at 0x)\n1, a constant in the code of parsed::main at ONEFROM";
    reads(&["shifted"], [shifted, "8 was computed from numbers in a text of the code at SHIFTED"]);
}

/// A calculation that left the number as it was did not make it, also where it asks for all 8 bytes of a number of which 4 go on: `(n % 1000) as u32` of 12. With a number of the program's
/// that left it so, as a 0 that is added, the line is the one where they were used together: that number can be the fault.
#[test]
fn a_number_that_a_calculation_left_as_it_was_is_that_of_the_line_that_made_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, of, marker) in [("down64", "12", &["11", "1"][..], "NEXT64"), ("rest64", "12", &["11", "1"], "NEXT64"), ("rest500", "12", &["11", "1"], "NEXT64"), ("nextbelow64", "-12", &["-11", "1"], "NEXTBELOW"),
                                          ("once64", "12", &["11", "1", "1"], "ONCE64"), ("plus64", "12", &["11", "1", "0"], "PLUS64"), ("times64", "12", &["11", "1", "1"], "TIMES64"),
                                          ("or64", "12", &["11", "1", "0"], "OR64"), ("shift64", "12", &["11", "1", "0"], "SHIFT64")] {
            let Some(a) = explained(program, mode) else { return };
            // An input of 8 bytes, of whose type nothing is known there, is shown without its sign.
            let of: Vec<&str> = of.iter().map(|n| if build == "optimised" && *n == "-11" { "18446744073709551605" } else { n }).collect();
            assert_eq!(sorted(&a.steps()[0]), sorted(&format!("computed {value} from {}", of.join(", "))), "{mode} {build}: {}", a.text());
            // The optimised build may say that it computed in 4 bytes. In the debug build the sum is made in 8.
            let narrow = if build == "optimised" && a.text().contains(&format!("retrace:   {value} was computed in 4 bytes from ")) { "in 4 bytes " } else { "" };
            assert_eq!(a.line_said(&format!("{value} was computed {narrow}from {} values at ", of.len())), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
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

/// Optimised code writes two numbers of 4 bytes with one constant, and a constant of the same bits is one number of 8. Nothing in the code says which: the part is said to be the constant's, and
/// 429496734269 isn't named, which loses it where it was the program's.
#[test]
fn a_constant_that_can_be_two_numbers_is_not_named_as_one() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "constpair") else { return };
        assert!(!a.text().contains("429496734269"), "{build}: {}", a.text());
        if build == "debug" { continue; }
        for mode in ["constpair", "constlong"] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.text().contains("retrace:   61 may be the low byte of a longer value, a constant in the code of cuts::main"), "{mode} {build}: {}", a.text());
            let last = a.op["origin"]["steps"].as_array().and_then(|steps| steps.last()).unwrap();
            assert_eq!((&last["kind"], &last["value"], &last["of"]), (&json!("constant"), &json!("61"), &json!({"size": 8})), "{mode} {build}: {last}");
        }
    }
}

/// A constant below 0 has ones in its upper half, and so have -1000 with a -1 after it and a colour that ends with 255 and 255. So it isn't named, with its sign or without.
#[test]
fn a_constant_below_0_is_not_named() {
    for (build, program) in BOTH_CUTS {
        for mode in ["constbelow", "constsigns"] {
            let Some(a) = explained(program, mode) else { return };
            assert!(mode == "constbelow" || !a.text().contains("18446744073709550616") && !a.text().contains("-1000 as i64"), "{mode} {build}: {}", a.text());
            if build == "debug" { continue; }
            assert!(a.text().contains("retrace:   24 may be the low byte of a longer value, a constant in the code of cuts::main"), "{mode} {build}: {}", a.text());
            let last = a.op["origin"]["steps"].as_array().and_then(|steps| steps.last()).unwrap();
            assert_eq!((&last["value"], &last["of"]), (&json!("24"), &json!({"size": 8})), "{mode} {build}: {last}");
        }
    }
}

/// A pair of numbers that is passed in one register, and one number of 8 bytes that has the same bits: the code that takes the upper half out is the same. The line is said, and the 429496734269
/// is not, which the pair never was. Nor is it in the debug build: a struct of three members is one constant there (`constthree`), which rustc 1.95 loads and rustc 1.100 can build by `mov` and
/// `movk`, as both build a number.
#[test]
fn a_line_does_not_name_a_constant_that_can_be_two_numbers() {
    let last = "a constant in the code of cuts::main";
    for (build, program) in BOTH_CUTS {
        for (mode, marker) in [("constsecond", "SECOND"), ("constsecondnow", "SECOND"), ("constupper", "UPPERHALF")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains("429496734269"), "{mode} {build}: {}", a.text());
            // Optimised, rustc 1.95 keeps the word in a register over the system call of the other two, and it is not followed there. Not so rustc 1.100, which has the line.
            if build == "optimised" && mode != "constsecondnow" { continue; }
            assert!(a.text().contains(last), "{mode} {build}: {}", a.text());
            if build == "debug" { constant_at(&a, "main", if mode == "constupper" { "UPPERFROM" } else { "SECONDFROM" }); }
            // The debug build has a pair in two registers.
            if build == "debug" && marker == "SECOND" { continue; }
            assert_eq!(a.line_said("100 is bits 32 to 63 of a longer value at "), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
            assert!(a.text().contains(&format!("100 may be bits 32 to 63 of a longer value, {last}")), "{mode} {build}: {}", a.text());
        }
        let Some(a) = explained(program, "constthree") else { return };
        // As the compiler lays them out, or as they are written.
        let all = [300_000u64 | 9 << 32 | 7 << 48, 9 | 7 << 16 | 300_000 << 32];
        assert!(!all.iter().any(|n| a.text().contains(&n.to_string())) && a.text().contains(last), "{build}: {}", a.text());
    }
}

/// Two or four numbers in one constant of 8 or 4 bytes, and one number that is cut: the code of all of them is alike, so none is named. One of the first is the end of `0..100`, below which there is
/// nothing. As the debug build stores the members of some by themselves, what it says of those is that they are constants.
#[test]
fn a_part_of_a_constant_does_not_name_all_of_it() {
    let last = "a constant in the code of cuts::main";
    let modes = [("constend", "100", "bits 32 to 63 of", "429496729600"), ("constred", "7", "the low byte of", "50462983"), ("constgreen", "1", "bits 8 to 15 of", "50462983"),
                 ("constlo", "700", "the low 2 bytes of", "328380"), ("constreal", "4464", "the low 2 bytes of", "70000")];
    for (build, program) in BOTH_CUTS {
        for (mode, part, place, all) in modes {
            let Some(a) = explained(program, mode) else { return };
            let said = [format!("{part} may be {place} a longer value, {last}"), format!("{part} is {last}")];
            assert!(a.text().contains(&said[0]) || build == "debug" && a.text().contains(&said[1]), "{mode} {build}: {}", a.text());
            assert!(!a.text().contains(all), "{mode} {build}: {}", a.text());
            // Where the debug build stores the members by themselves, each has the line that wrote it.
            let written = match mode { "constend" => Some("ENDFROM"), "constred" | "constgreen" => Some("COLOURFROM"), _ => None };
            if let Some(marker) = written.filter(|_| build == "debug") { constant_at(&a, "main", marker); }
        }
    }
}

/// The bytes 0x20, 0x90, 255 and 255 have the bits of -28640, and 0xfc18 with three 0xffff those of -1000. Nobody had these numbers.
#[test]
fn a_colour_that_ends_with_255_is_no_number_below_zero() {
    for (build, program) in BOTH_CUTS {
        for (mode, never, said) in [("constblue", [" -28640", "4294938656"], "32 may be the low byte of"), ("constdeep", [" -1000", "18446744073709550616"], "64536 may be the low 2 bytes of")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(never.iter().all(|n| !a.text().contains(n)), "{mode} {build}: {}", a.text());
            // The debug build can have each of them as a constant of its own.
            if build != "debug" { assert!(a.text().contains(&format!("retrace:   {said} a longer value, a constant in the code of cuts::main")), "{mode} {build}: {}", a.text()); }
        }
    }
}

/// What nothing wrote is a constant too: a static that is read through a pointer, of which the code only has the address, an entry of a table, and eight bytes that unoptimised code copies with one
/// load and one store.
/// Where the assert shows the whole number, it is the program's.
#[test]
fn a_constant_that_lies_in_memory_is_not_named_as_one_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, all) in [("conststatic", "429496734269"), ("consteight", "578437695752307201")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(all), "{mode} {build}: {}", a.text());
            // The debug build copies the pair and reads the second by itself.
            if mode == "conststatic" && build != "debug" { assert_eq!(a.line_said("100 is bits 32 to 63 of a longer value at "), marker_line(CUTS, "SECOND"), "{build}: {}", a.text()); }
        }
        let Some(a) = explained(program, "consttable") else { return };
        assert!(a.text().contains("retrace:   1 may be bits 8 to 15 of a longer value, and was read from a table in the code of cuts::main") && !a.text().contains("50462983"), "{build}: {}", a.text());
        let Some(a) = explained(program, "constshown") else { return };
        // Neither build says the 70000: where the part came from has to be said.
        let whence = |l: &String| l.starts_with("retrace:   4464 may be the low 2 bytes of ") && l.ends_with(", a constant in the code of cuts::main");
        assert!(a.text.iter().any(whence), "{build}: {}", a.text());
    }
}

/// What a list says that an operand is a part of was one number too, and what an entry of a table was chosen by. Members that were written one after the other and are read as one word were none,
/// 5 << 32 | 700 and 700 << 16 | 1 << 8 | 2. The member that chose is followed by itself, to the line that wrote it and not to that of its neighbours.
#[test]
fn members_that_are_read_as_one_word_are_no_number_in_a_list() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "listhi") else { return };
        assert!(a.line_said("6 was computed from 5") == marker_line(CUTS, "LISTHI") && !a.text().contains("21474837180"), "{build}: {}", a.text());
        let Some(a) = explained(program, "idxkind") else { return };
        assert!(!a.text().contains("45875458") && a.text().contains("retrace:   parsed from the text \"2\""), "{build}: {}", a.text());
        assert_eq!(a.line_said("255 was computed from 85, an entry of a table in the code of cuts::price_of, chosen by 2"), marker_line(CUTS, "IDXKIND"), "{build}: {}", a.text());
    }
}

/// One number of the program's keeps its name there: a product that a line cuts, and a `usize` that is all of the index.
#[test]
fn one_number_that_is_cut_is_named_in_a_list() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "listreal") else { return };
        assert_eq!(a.line_said("2734 was computed from 2733, bits 8 to 31 of 699678, at "), marker_line(CUTS, "LISTREAL"), "{build}: {}", a.text());
        let Some(a) = explained(program, "idxwhole") else { return };
        assert_eq!(a.line_said("36 was computed from 12, an entry of a table in the code of cuts::price_at, chosen by 3 (8 bytes at "), marker_line(CUTS, "IDXWHOLE"), "{build}: {}", a.text());
    }
}

/// Two numbers that were written one after the other and are read as one word are no number, 5 << 16 | 700. The first came from a `u64` of its own: that this was one number says nothing of the word.
#[test]
fn a_number_that_was_cut_before_does_not_name_the_word_it_was_put_into() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "halvesread") else { return };
        assert!(!a.text().contains("328380") && a.text().contains("retrace:   parsed from the text \"700\""), "{build}: {}", a.text());
    }
}

/// `n as i8` of an `i32` of 237 is -19 on the line that extends the sign. The byte that is followed is the same before it, and the line of the sum was said to have computed the -19.
#[test]
fn a_sign_that_made_another_number_of_a_parameter_has_its_line() {
    let Some(a) = explained(BOTH_CUTS[0].1, "signkfar") else { return };
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "SIGNK")), "{}", a.text());
    // One that was given the byte only widened it.
    let Some(a) = explained(BOTH_CUTS[0].1, "signgiven") else { return };
    assert!(!a.lines_of(CUTS).contains(&marker_line(CUTS, "SIGNWIDE")), "{}", a.text());
    // A later cast made the number of the sum again: the line that made -19 of it didn't make that.
    let Some(a) = explained(BOTH_CUTS[0].1, "signback") else { return };
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "MODEK")), "{}", a.text());
}

/// A sum of an `int` in C is no number below 0 where only a later line takes its lowest byte for one: 211 of 206 and 5, and no -45 of -50. So is the 237 of a sum in Rust that C stores as an
/// `int8_t` and reads again, with no instruction that takes it out of its register.
#[test]
fn a_sum_in_c_did_not_make_the_sign_that_another_line_gave_it() {
    for ((mode, n, made, never, sum), program) in in_both([("c_minus", "-45", "211 was computed from 206", "-50", "CMINUS"), ("c_minusover", "-106", "406 was computed from 206", "-50", "CMINUSOVER")]) {
        for built in ["0", "2"] {
            let Some(a) = explained(program, &format!("{mode}{built}")) else { return };
            // The build -O2 says what the ignored row below asks, and no sum of the -50. Of `c_signed` the line and the inputs are asked below, and the sign in the ignored row after this one.
            if built == "2" { assert!(a.lines_of("c/cuts_c.c").contains(&marker_line("c/cuts_c.c", sum)) && !a.text().contains("computed from -50"), "{mode}{built}: {}", a.text()); continue; }
            assert!(!a.text().contains(&format!("retrace:   {n} was computed")) && !a.says_number(never), "{mode}{built}: {}", a.text());
            assert_eq!(a.line_said(&format!("{made} at ")), marker_line("c/cuts_c.c", sum), "{mode}: {}", a.text());
        }
    }
    // The -19 of 237 is said at the sum's line, and the check notes that more was left than that.
    let Some((a, stderr)) = explained_with(BOTH_CUTS[0].1, &["c_signed0"], &[(util::SENTENCES, "1")]) else { return };
    assert!(stderr.contains(util::LEFT_MORE) && !stderr.contains(util::NOT_BORNE_OUT) && !stderr.contains(util::NAMES_MORE), "{stderr}");
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "SUM32")), "{}", a.text());
    for of in [200, 37] { assert!(a.text().contains(&format!("retrace:     {of} (4 bytes at ")), "{of}: {}", a.text()); }
}

#[test]
#[ignore = "the sign that a later line gave is said at the line of the sum"]
fn a_sum_in_c_of_two_signed_numbers_is_said_without_the_sign_of_a_later_line() {
    for mode in ["c_signed0", "c_signed2"] {
        for (_, program) in BOTH_CUTS {
            let Some(a) = util::where_more_is_left(|| explained(program, mode)) else { return };
            assert!(!a.text().contains("retrace:   -19 was computed"), "{mode}: {}", a.text());
        }
    }
}

#[test]
#[ignore = "-O2: the sign that a later line gave is said at the line of the sum"]
fn a_sum_in_c_is_said_at_the_line_that_cut_it_in_optimised_c() {
    for (mode, n, never) in [("c_minus2", "-45", "-50"), ("c_minusover2", "-106", "-50")] {
        for (_, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(&format!("retrace:   {n} was computed")) && !a.says_number(never), "{mode}: {}", a.text());
        }
    }
}

/// One line calculated and cut, and the assert expected the longer number. What it was calculated from is listed where each number can be said with the sign of the byte that is followed:
/// -56 and 200 can't, since the 200 would be said as -56.
#[test]
fn a_number_that_does_not_fit_with_the_sign_it_would_be_said_with_is_not_listed_as_a_byte() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgnsum") else { return };
        assert!(!a.text().contains("retrace:     -56 (1 byte at ") || a.text().contains("retrace:     200 ("), "{build}: {}", a.text());
        // A debug build loads the operands of a product and of a difference in their 4 bytes, an optimised one in the 1 that goes on.
        let debug = build == "debug";
        for (mode, said) in [("sgnsumn", if debug { &["4294967196 (-100 as i32)"][..] } else { &["156 (-100 as i8)"][..] }),
            ("sgnmul", if debug { &["  4294967196 (-100 as i32) (4 bytes at ", "  4 (4 bytes at "][..] } else { &["  156 (1 byte at ", "the low byte of a longer value", "  4 (1 byte at "][..] }),
            ("sgndiv", &["  -100 (4 bytes at ", "  7 (4 bytes at "][..]), ("sgnrem", &["  -100 (4 bytes at ", "  7 (4 bytes at "][..]),
            ("sgnshr", if debug { &["  1 (1 byte at "][..] } else { &["  206 (2 bytes at ", "bits 1 to 8 of a longer value"][..] }),
            ("sgnsensor", if debug { &["  18 (4 bytes at ", "  21 (4 bytes at "][..] } else { &["  18 (1 byte at ", "  21 (1 byte at "][..] })] {
            let Some(a) = explained(program, mode) else { return };
            for said in said { assert!(a.text().contains(said), "{mode} {build}: {said:?}\n{}", a.text()); }
            // The 206 that was shifted is said as bits of a longer value, and not by its other bits, 2147483598.
            if mode == "sgnshr" && debug { assert!(a.text().contains("  206 (2 bytes at ") && a.text().contains("), bits 1 to 8 of a longer value"), "{}", a.text()); }
        }
    }
    // -100 and -100 into a byte: neither of them is said as the 156 of its byte alone, and no sum of them as anything but -200.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgnsumn") else { return };
        assert!(a.text.iter().filter(|l| l.contains("  156 ")).all(|l| l.contains("-100")), "{build}: {}", a.text());
        assert!(!a.text().contains("retrace:     -56 ") && !a.text().contains("retrace:     200 "), "{build}: {}", a.text());
    }
}

/// `-100 >> 1` with the shift in a register: the bits 1 to 31 of -100, 2147483598, are no number of the program's.
#[test]
fn a_number_below_zero_that_an_arithmetic_shift_read_is_not_named_by_its_other_bits() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgnshr") else { return };
        assert!(!a.text().contains("2147483598"), "{build}: {}", a.text());
        // The -100 is not named: the 206 that was shifted is said as bits of a longer value.
        if build == "debug" { assert!(a.text().contains("206 (2 bytes at ") && a.text().contains("), bits 1 to 8 of a longer value"), "{}", a.text()); }
    }
}

/// A sum and a difference are the same instruction with a sign and without, so the type of what they make says nothing of the numbers that went in: both readings are said where nothing tells.
#[test]
fn a_number_whose_sign_nothing_tells_is_said_both_ways() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker, of) in [("lead32", "295", "SGNLEAD", ["4294967291 (-5 as i32) (4 bytes at ", "4294966996 (-300 as i32) (4 bytes at "]),
                                          ("gap16", "100", "SGNSHORT", ["40100 (-25436 as i16) (2 bytes at ", "40000 (-25536 as i16) (2 bytes at "])] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(&format!("{value} was computed from 2 values at ")), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
            for of in of { assert!(a.text().contains(&format!("\nretrace:     {of}")), "{mode} {build}: {of:?}\n{}", a.text()); }
        }
        // The reading by the type of the result comes first, and is the `value` of the JSON.
        let Some((a, mut of)) = operands(program, "less32", "SGNCOUNT") else { return };
        of.sort();
        assert_eq!(of, [("-294967173", Some("4000000123")), ("1000000000", None)].map(|(n, other)| (n.to_string(), other.map(String::from))), "{build}: {}", a.op);
        assert!(["-294967173 (4000000123 as u32)", "1000000000"].iter().all(|of| a.text().contains(&format!("\nretrace:     {of} (4 bytes at "))), "{build}: {}", a.text());
        // Of 123 nothing tells the type here, neither the debug info nor the number.
        let Some((a, mut of)) = operands(program, "gap32", "SGNCOUNT") else { return };
        of.sort();
        assert_eq!(of, [("4000000000", "-294967296"), ("4000000123", "-294967173")].map(|(n, other)| (n.to_string(), Some(other.to_string()))), "{build}: {}", a.op);
        // The step after it says the same number in the same order.
        let Some(a) = explained(program, "chain32") else { return };
        assert_eq!(a.line_said("-294967166 was computed from -294967173 (4000000123 as u32) at "), marker_line(CUTS, "SGNNEXT"), "{build}: {}", a.text());
        assert_eq!(a.line_said("-294967173 (4000000123 as u32) was computed from -294967196 (4000000100 as u32) at "), marker_line(CUTS, "SGNFIRST"), "{build}: {}", a.text());
        // One of 2 bytes is followed as the number of its type: the write left -300, which 12 bits of another one with their sign are. Those are followed to what made them.
        let Some(a) = explained(program, "sgnfew") else { return };
        assert!(a.text().contains("value after: -300") && !a.text().contains("value after: 65236") && !a.text().contains("65236 (-300 as i16) is "), "{build}: {}", a.text());
        if build == "debug" { continue; }
        assert_eq!(a.line_said("-400 was computed from 65236 (-300 as i16) at "), marker_line(CUTS, "SGNFEW"), "{build}: {}", a.text());
    }
}

#[test]
#[ignore = "sgnfew, optimised: the line of the sum of the 1000 is not said"]
fn a_few_numbers_with_a_sign_have_the_line_of_their_sum_in_optimised_code() {
    let Some(a) = explained(BOTH_CUTS[1].1, "sgnfew") else { return };
    let raw = format!("{CUTS}:{}", marker_line(CUTS, "SGNRAW"));
    assert!(a.text.iter().any(|l| l.contains(" was computed from 1000") && l.ends_with(&raw)), "{}", a.text());
}

/// An instruction tells the sign of a number that it read itself, and not of one that another number was made of before: the rest of 4000000123 by 1000 is loaded with its sign, and 7232 of 40000 is
/// an `i16`. And a number below 0 that was shifted down is still below 0, though its bits in the word are 16309 without the sign.
#[test]
fn a_sign_is_of_the_number_that_the_instruction_read() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgnslot") else { return };
        assert_eq!(a.line_said("123 was computed from 4000000123 at "), marker_line(CUTS, "SGNSLOT"), "{build}: {}", a.text());
        assert!(!a.text().contains("-294967173"), "{build}: {}", a.text());
        // Without optimisation the line of the sum of `sgnpcm` is not said: the ignored row below.
        let Some(a) = explained(program, "sgnpcm") else { return };
        let said = "7232 was computed from 40000 (-25536 as i16)";
        if build == "optimised" { assert_eq!(a.line_said(&format!("{said} at ")), marker_line(CUTS, "SGNPCM"), "{build}: {}", a.text()); }
        else { assert!(a.text().contains(&format!("retrace:   {said}")), "{build}: {}", a.text()); }
        assert!(!a.text().contains("-25536 at "), "{build}: {}", a.text());
        let Some(a) = explained(program, "sgnhalves") else { return };
        assert_eq!(a.line_said("-325 was computed from 2 values at "), marker_line(CUTS, "SGNHALVES"), "{build}: {}", a.text());
        assert!(["16309", "32518", "1073741749"].iter().all(|n| !a.says_number(n)), "{build}: {}", a.text());
        assert!(build != "debug" || ["\nretrace:     -75 (", "\nretrace:     -250 ("].iter().all(|of| a.text().contains(of)), "{build}: {}", a.text());
    }
    // The sum that has a sign was made of it, and what takes the number itself has it without one: the program has both.
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgnboth") else { return };
        assert_eq!(a.line_said("649 was computed from 2 values at "), marker_line(CUTS, "SGNBOTH"), "{build}: {}", a.text());
        assert!(a.text().contains("\nretrace:     64936 (-600 as i16) (2 bytes at "), "{build}: {}", a.text());
    }
    // Bits that are a number without a sign, of a number that has one: nothing tells that of the longer one.
    for (build, program) in BOTH_CUTS {
        for (mode, said, marker) in [("sgnpage", "3797 was computed from 3796, bits 0 to 11 of a longer value, at ", "SGNPAGE"),
                                     ("sgnkind", "4078 was computed from 4077, bits 4 to 15 of a longer value, at ", "SGNKIND")] {
            let Some(a) = explained(program, mode) else { return };
            assert_eq!(a.line_said(said), marker_line(CUTS, marker), "{mode} {build}: {}", a.text());
        }
    }
    // A member of a C struct that has a sign, which one instruction takes out of its word with it.
    for mode in ["c_twelve0", "c_twelve2"] {
        let Some(a) = explained(retrace_guest::CUTS, mode) else { return };
        let a = open(a, "32468");
        assert_eq!(a.line_said("-299 was computed from -300, bits 0 to 11 of a longer value, at "), marker_line("c/cuts_c.c", "CTWELVE"), "{mode}: {}", a.text());
        assert!(!a.says_number("3796"), "{mode}: {}", a.text());
    }
}

#[test]
#[ignore = "sgnpcm without optimisation: the line of the sum that made the number is not said, which 0.5.2 names"]
fn a_sound_sample_has_the_line_of_its_sum() {
    let Some(a) = explained(BOTH_CUTS[0].1, "sgnpcm") else { return };
    assert_eq!(a.line_said("7232 was computed from 40000 (-25536 as i16) at "), marker_line(CUTS, "SGNPCM"), "{}", a.text());
}

/// The same of 8 bytes. An index that is moved by -2 is ordinary: `(base as isize + step) as usize`, and so is a balance below 0 that a payment evens out. No one line of either program had
/// 18446744073709551614 alone.
#[test]
fn a_number_of_8_bytes_whose_sign_nothing_tells_is_said_both_ways() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker, of) in [("sgnstep", "12", "SGNSTEP", ["14", "18446744073709551614 (-2 as i64)"]), ("sgnowed", "700", "SGNOWED", ["18446744073709551316 (-300 as i64)", "1000"])] {
            let Some(a) = explained(program, mode) else { return };
            // Two functions of one sum are one in the optimised build.
            let line = a.line_said(&format!("{value} was computed from 2 values at "));
            assert!(line == marker_line(CUTS, marker) || build == "optimised" && mode == "sgnstep" && line == marker_line(CUTS, "SGNOWED"), "{mode} {build}: {}", a.text());
            for of in of { assert!(a.text().contains(&format!("\nretrace:     {of} (8 bytes at ")), "{mode} {build}: {of:?}\n{}", a.text()); }
        }
        // By the type of the result this one is below 0, and that reading comes first.
        let Some(a) = explained(program, "sgnhash") else { return };
        assert_eq!(a.line_said("-3750763034362896579 was computed from -3750763034362895579 (14695981039346656037 as u64) at "), marker_line(CUTS, "SGNHASH"), "{build}: {}", a.text());
    }
}

/// 8 bits of a `u16` that are a `u8` of 200, and of which an `i8` was made: they are said both ways, and so is the number that the next step follows. The program had no -56.
#[test]
fn a_byte_that_was_taken_out_of_a_word_stays_said_both_ways() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "sgneight") else { return };
        // The result is below 0, so that it is taken for an `i8` where the debug info doesn't have its type.
        assert_eq!(a.line_said("-46 was computed from 200 (-56 as i8) at "), marker_line(CUTS, "SGNEIGHT"), "{build}: {}", a.text());
        assert_eq!(a.line_said("200 (-56 as i8) is bits 5 to 12 of "), marker_line(CUTS, "SGNTAKEN"), "{build}: {}", a.text());
        assert!(!a.text().contains("retrace:   -56 "), "{build}: {}", a.text());
    }
}

/// A difference that is cast and then divided: the division has a sign or none for the difference, and says nothing of the two numbers. No line of `sgnmid` had 4294966996, and none of `sgnlap`
/// -294967173.
#[test]
fn a_sign_that_a_division_gave_a_difference_is_not_that_of_its_numbers() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker, size, of) in [("sgnmid", "152", "SGNMID", 4, ["5", "4294966996 (-300 as i32)"]), ("sgnspan", "152", "SGNSPAN", 8, ["5", "18446744073709551316 (-300 as i64)"]),
                                                ("sgnlap", "17", "SGNLAP", 4, ["-294967173 (4000000123 as u32)", "-294967296 (4000000000 as u32)"])] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.text().contains(&format!("retrace:   {value} was computed ")) && a.lines_of(CUTS).contains(&marker_line(CUTS, marker)), "{mode} {build}: {}", a.text());
            for of in of { assert!(a.text().contains(&format!("\nretrace:     {of} ({size} bytes at ")), "{mode} {build}: {of:?}\n{}", a.text()); }
        }
        // A number of the code's too, where it is named.
        let Some(a) = explained(program, "sgnlit") else { return };
        assert!(a.text().contains("retrace:   35002 was computed "), "{build}: {}", a.text());
        assert!(a.text().matches("4294897296").count() == a.text().matches("4294897296 (-70000 as i32)").count(), "{build}: {}", a.text());
    }
}

/// An operand that was parsed from a text is what the text says, whatever sign the result has: 4000000000, and not -294967296, where a difference of two numbers without a sign is cast.
#[test]
fn a_number_from_a_text_has_the_sign_that_the_text_gives_it() {
    for (build, program) in BOTH_CUTS {
        for (mode, said) in [("sgncount", &["  4000000000, parsed from the text \"4000000000\"", "  100, parsed from the text \"100\""][..]), ("sgnless", &["  -5, parsed from the text \"-5\""])] {
            let Some(a) = explained(program, mode) else { return };
            for said in said { assert!(a.text().contains(said), "{mode} {build}: {said:?}\n{}", a.text()); }
            assert!(!a.text().contains("-294967296"), "{mode} {build}: {}", a.text());
        }
    }
}

/// A number below 0 that was shifted down in more bytes than it has is said to be computed at that line, and not to be some bytes of what the register had: 9223372036854775798 for -10.
#[test]
fn a_number_below_zero_that_was_shifted_down_is_no_part_of_a_longer_one() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, marker) in [("midbelow", "-10", "MIDBELOW"), ("midlater", "-10", "MIDBELOW"), ("fixed32", "-196608", "FIXED32"), ("fixedup", "196608", "FIXED32"), ("fixed16", "-768", "FIXED16")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(" bytes of 9223372036854775798") && !a.text().contains(&format!("{value} is the low ")), "{mode} {build}: {}", a.text());
            if build == "optimised" { assert_eq!(a.line_said(&format!("{value} was computed from 2 values")), marker_line(CUTS, marker), "{mode}: {}", a.text()); }
        }
    }
    // The bytes of a number whose highest bit is set, taken out by such a shift, are still said to be that.
    for (build, program) in BOTH_CUTS {
        // Nothing says in the debug build that the constant is one number.
        for (mode, said) in [("hash16", if build == "debug" { "40503 is bits 16 to 31 of a longer value" } else { "40503 is bits 16 to 31 of a longer value at " }), ("hash8", if build == "debug" { "55 is the low byte of a longer value" } else { "55 is bits 16 to 23 of a longer value at " })] {
            let Some(a) = explained(program, mode) else { return };
            assert!(a.text().contains(&format!("retrace:   {said}")), "{mode} {build}: {}", a.text());
        }
    }
    // Half of a `u64` in a debug build is a number that the program had.
    let Some(a) = explained(retrace_guest::CUTS, "halfword") else { return };
    assert_eq!(a.steps()[0], "part -10", "{}", a.text());
    // The cut and the sum are one line. The sentence of the cut says no place; the next one, of the sum, names it.
    assert!(a.text().contains("retrace:   -10 is the low 4 bytes of 9223372036854775798\nretrace:   9223372036854775798 was computed from "), "{}", a.text());
    assert_eq!(a.line_said("9223372036854775798 was computed from "), marker_line(CUTS, "HALFWORD"), "{}", a.text());
}

/// Optimised code divides a number below 0 by a constant with a shift that puts zeros above, and adds the sign's bit: what the whole register has, 144115188075855867 for -5, is no number
/// of the program's where only the lower bytes go on. A quotient that the program stores whole, and one of numbers without a sign, are still said to be the longer number.
#[test]
fn a_quotient_below_zero_that_was_cut_is_no_part_of_a_longer_one() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, from, marker) in [("byk", "-5", "-5000", "BYK"), ("byten", "-12", "-120", "BYTEN"), ("bystored", "-7", "-7000", "BYSTORED"), ("byshort", "-9", "-9000", "BYSHORT"), ("bydur", "-5", "2 values", "BYDUR")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(&format!("{value} is the low ")), "{mode} {build}: {}", a.text());
            if build == "optimised" { assert_eq!(a.line_said(&format!("{value} was computed from {from}")), marker_line(CUTS, marker), "{mode}: {}", a.text()); }
        }
        // A quotient by 4 is shifted the same way (half of a sum is `midbelow`, which a function that says so would be merged with). A shift that 1 is added to in 4 bytes leaves nothing above, and 5000 by 1000 is the same number in all bytes.
        for (mode, value) in [("byquarter", "-25"), ("byfive", "5")] {
            let Some(a) = explained(program, mode) else { return };
            assert!(!a.text().contains(&format!("retrace:   {value} is the low ")), "{mode} {build}: {}", a.text());
        }
        let Some(a) = explained(program, "byplus1") else { return };
        assert!(a.text().contains("retrace:   -12 was computed "), "{build}: {}", a.text());
        // Of a quotient without a sign only a debug build is asked: what an optimised one names by 1000 is wrong still (R5r-56).
        for (mode, part, whole) in [("bywhole", "-5 is the low ", "-4294967301"), ("byunsigned", "5 is the low ", "4294967301")] {
            if mode == "byunsigned" && build == "optimised" { continue; }
            let Some(a) = explained(program, mode) else { return };
            assert!(a.text().contains(&format!("retrace:   {part}")) && a.text().contains(whole), "{mode} {build}: {}", a.text());
        }
    }
}

/// A quotient that is 0, a shift whose result a caller widens, and a remainder, all below 0: none is said to be some bytes of what no shift of the program's left.
#[test]
fn a_quotient_of_0_a_widened_shift_and_a_remainder_below_0_name_no_longer_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, value) in [("byzero", "0"), ("fixedwide", "-768"), ("byrem", "-234")] {
            // The optimised `fixedwide` is not followed: a sentence about its multiplication is held back, as in DR23a. So the check for such sentences is not asked for there.
            let held = mode == "fixedwide" && build == "optimised";
            let Some((a, stderr)) = explained_with(program, &[mode], if held { &[(util::SENTENCES, "1")][..] } else { &[][..] }) else { return };
            if held { assert!(!stderr.contains(util::NAMES_MORE) && !a.text().contains(" was computed from ") && !a.text().contains(" is the low "), "{mode} {build}: {}\n{stderr}", a.text()); }
            assert!(!a.text().contains(&format!("retrace:   {value} is the low ")), "{mode} {build}: {}", a.text());
        }
    }
}

/// What the shift of a compiler's own division leaves is no number of the program's: 536870912625, for 4294967301000 / 1000.
#[test]
fn the_shift_in_front_of_a_division_leaves_no_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, value, whole, never) in [("udivk", "5", "4294967301000", "536870912625"), ("udivus", "5", "4294967301000000", "bits 6 to"), ("udivday", "5", "103079215224", "12884901903"),
            ("udivhour", "5", "15461882283600000", "bits 7 to"), ("udivten", "5", "42949673010", "bits 1 to"), ("udiv32", "306783", "4294967", "2147483")] {
            let Some(a) = explained(program, mode) else { return };
            // By 1000 the optimised code shifts first, and the input is not named. `udiv_k` and `by_unsigned` are the same code, which is there once, with the line of the first.
            let said = if (mode == "udivk" || mode == "udiv32") && build == "optimised" { "a longer value" } else { whole };
            assert!(a.text().contains(said) && !a.text().contains(never), "{mode} {build}: {}", a.text());
            assert!(a.text().contains(&format!("{value} ")), "{mode} {build}: {}", a.text());
            if said == "a longer value" { assert_eq!(a.line_said(&format!("could not follow it further: {value} was computed from a longer value at ")), marker_line(CUTS, if mode == "udivk" { "BYUNSIGNED" } else { "UDIV32" }), "{mode}: {}", a.text()); }
        }
    }
}

/// A shift by 32 in front of a multiplication takes a member out of a struct: both members are not one number.
#[test]
fn a_member_that_is_divided_is_not_said_as_both_members() {
    for (build, program) in BOTH_CUTS {
        let Some(a) = explained(program, "udivfield") else { return };
        assert!(!a.text().contains("computed from 300647710723"), "{build}: {}", a.text());
    }
}

/// A divisor with 2 to the 8th or the 16th in it shifts by whole bytes first: what that leaves is no number of the program's either.
#[test]
fn a_shift_by_whole_bytes_in_front_of_a_division_leaves_no_number() {
    for (build, program) in BOTH_CUTS {
        for (mode, never, bits, marker) in [("upre32000", "625", "bits 8 to", "UPRE32000"), ("upre458752", "35", "bits 16 to", "UPRE458752"), ("upre1792w", "35", "bits 8 to", "UPRE1792W")] {
            let Some(a) = explained(program, mode) else { return };
            let named = [format!("from {never},"), format!("from {never} "), format!("retrace:   {never} ")];
            assert!(!named.iter().any(|n| a.text().contains(n.as_str())) && !a.text().contains(bits) && a.text().contains(" 5 was computed from "), "{mode} {build}: {}", a.text());
            if build == "optimised" { assert_eq!(a.line_said("could not follow it further: 5 was computed from a longer value at "), marker_line(CUTS, marker), "{mode}: {}", a.text()); }
        }
        // A shift that the program wrote itself: what was shifted is named whole, or as a longer value.
        let Some(a) = explained(program, "upreown") else { return };
        assert!(a.text().contains("3000000") || a.text().contains("a longer value"), "{build}: {}", a.text());
    }
}

/// A division whose quotient a later line goes on with: the line that is named is the one that made the value.
#[test]
fn the_line_that_is_named_is_that_of_the_value_and_not_of_the_shift() {
    let Some(a) = explained(BOTH_CUTS[1].1, "udivlater") else { return };
    assert_eq!(a.line_said("could not follow it further: 307 was computed from a longer value at "), marker_line(CUTS, "UDIVLATER2"), "{}", a.text());
}

/// What `explain` says where the steps that it may go back are used up.
const TOO_MANY: &str = "retrace:   could not follow it further: it was computed in too many steps";

/// A checksum over 1,000 numbers is answered whole within 2,000,000 steps back. That limit is this row's own and shows how few are enough; it says nothing of the one that `explain` has, which is larger. A search
/// that goes back over the whole loop for each of its numbers needs hundreds of times as many, and took minutes.
#[test]
fn a_checksum_over_many_numbers_needs_few_steps_back() {
    for (build, program, mode) in [("debug", retrace_guest::CUTS, "fnvint"), ("optimised", retrace_guest::CUTS_O, "fnv1000")] {
        let Some((a, _)) = explained_with(program, &[mode], &[("RETRACE_EXPLAIN_BACK", "2000000")]) else { return };
        assert!(a.text().contains(" was computed from 1000 values") && !a.text().contains(TOO_MANY), "{mode} {build}: {}", a.text());
    }
}

/// The same of a checksum that holds two sums, each cut in every round.
#[test]
#[ignore = "60,000,000 steps back are not enough for it (150,000,000 where it isn't optimised), so explain names the checksum's line and says that it was computed in too many steps"]
fn a_checksum_of_two_sums_needs_few_steps_back() {
    for (build, program, values) in [("debug", retrace_guest::CUTS, " was computed from "), ("optimised", retrace_guest::CUTS_O, " was computed from 1000 values")] {
        let Some((a, _)) = explained_with(program, &["adler1000"], &[("RETRACE_EXPLAIN_BACK", "2000000")]) else { return };
        assert!(a.text().contains(values) && !a.text().contains(TOO_MANY), "{build}: {}", a.text());
    }
}

/// Where the steps that `explain` may go back are used up, it says so once, below what it had found by then, and says nothing of what it had not looked at to the end.
#[test]
fn a_search_that_uses_up_its_steps_stops_and_says_so() {
    for (build, program, mode) in [("debug", retrace_guest::CUTS, "parts"), ("optimised", retrace_guest::CUTS_O, "loaded")] {
        let trace = util::record_dynamic_args(program, &[mode]).1;
        let Some(whole) = asked(program, &trace, &[]) else { return };
        assert!(!whole.text().contains(TOO_MANY), "{mode} {build}: {}", whole.text());
        for steps in ["300", "3000"] {
            let Some(a) = asked(program, &trace, &[("RETRACE_EXPLAIN_BACK", steps)]) else { return };
            assert_eq!(a.text.iter().filter(|l| *l == TOO_MANY).count(), 1, "{mode} {build}, {steps} steps: {}", a.text());
            let mut left = whole.text.iter();
            for l in a.text.iter().take_while(|l| *l != TOO_MANY) { assert!(left.any(|of| of == l), "{mode} {build}, {steps} steps: {l:?}\n{}\n\n{}", a.text(), whole.text()); }
        }
        std::fs::remove_file(&trace).unwrap();
    }
}

/// The line that wrote a value is found without going back, so it is there when the steps are used up; and what one panic's value used up is not taken from the next one's.
#[test]
fn a_long_search_takes_nothing_from_the_next_panic() {
    for (build, program) in BOTH_CUTS {
        let trace = util::record_dynamic_args(program, &["twopanics"]).1;
        let (Some(whole), Some(a)) = (asked(program, &trace, &[]), asked(program, &trace, &[("RETRACE_EXPLAIN_BACK", "10000")])) else { return };
        let second = |a: &Answer| a.text.iter().rposition(|l| l.starts_with("retrace:   left is ")).unwrap();
        assert!(second(&a) > 0 && a.text[second(&a)..].iter().any(|l| l.contains(" 47 was computed from 2 values")), "{build}: {}", a.text());
        // The last line, where to look further, is of the first panic: its search stopped somewhere else.
        let of_second = |a: &Answer| a.text[second(a)..].iter().filter(|l| !l.starts_with("retrace:   ask: ")).cloned().collect::<Vec<_>>();
        assert_eq!(of_second(&a), of_second(&whole), "{build}");
        let first = a.text.iter().position(|l| l == TOO_MANY).unwrap();
        assert!(first < second(&a), "{build}: {}", a.text());
        assert_eq!(a.text[..first], whole.text[..first], "{build}");
        assert!(a.text[..first].iter().any(|l| l.contains("computed in cuts::") || l.contains("last write: cuts::")), "{build}: {}", a.text());
        std::fs::remove_file(&trace).unwrap();
    }
}

/// Debug only, the narrow rule: `(w + 1000) as u8` that a function returns is said and has no line, since the rule does not prove it here. The released 0.5.2 names no line either.
#[test]
fn a_cut_of_what_a_function_returns_has_no_line_yet() {
    let Some(a) = explained(BOTH_CUTS[0].1, "cutret") else { return };
    // The line of the cut is not said: the line named is main's, which ran after it.
    assert_eq!(a.ran_line("20 is the low byte of 1300"), line_of("\"cutret\" =>"), "{}", a.text());
    assert_eq!(a.line_said("1300 was computed from 300 at "), marker_line(CUTS, "BYRET"), "{}", a.text());
}

/// Debug only: a mask, a `let` and the parameter of a function that was put there prove no line under the narrow rule, and none is named, a wrong one least of all.
#[test]
fn a_cut_that_the_narrow_rule_cannot_prove_has_no_line() {
    let Some(a) = explained(BOTH_CUTS[0].1, "sumlater") else { return };
    assert_eq!(a.line_said("44 is the low byte of 300"), marker_line(CUTS, "LOWOF4"), "{}", a.text());
    for mode in ["cutlet", "cutinl"] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert!(!a.text.iter().any(|l| l.starts_with("retrace:   44 is the low byte of 300 at ")), "{mode}: {}", a.text());
    }
}

/// Debug only: a member of a tuple proves no line, and the line that reads it back cut nothing.
#[test]
fn a_cut_into_a_tuple_has_no_line() {
    let Some(a) = explained(BOTH_CUTS[0].1, "cuttup") else { return };
    assert!(!a.text.iter().any(|l| l.starts_with("retrace:   44 is the low byte of 300 at ")), "{}", a.text());
}

/// Optimised code loads 4 bytes of a u64 for a cast of a sum to 4 bytes or fewer, and those are no number of the program's: 3768441467 of 1769000000123. Nothing names them as one.
#[test]
fn what_was_loaded_of_a_longer_number_is_said_to_be_a_part_of_it() {
    const HASH: &str = "1311768467463790320";
    const START: [&str; 2] = ["1769000000123", "1769000000000"];
    // The numbers that the 4 bytes would be, and what the code makes of them in 4 bytes.
    for (mode, marker, words, shorter) in [("endstart", "ENDSTART", START, &[][..]), ("endbelow", "ENDBELOW", ["-8999999877", "-9000000000"], &[]), ("low8l", "LOW8L", START, &["3768441467", "3768441344"]),
        ("hashtag", "HASHTAG", [HASH, "97"], &["2596069104", "2596069009"]), ("hashsum", "HASHSUM", [HASH, "5000000300"], &["2596069104", "705033004", "3301102108"]),
        ("hashslot", "HASHSLOT", [HASH, "97"], &["2596069104", "2596069201"]), ("hashbits", "HASHBITS", [HASH, HASH], &["2596069104"]),
        // A hash of 2^63 and more is no number below 0, and an entry of an array in the frame is loaded with 4 bytes too.
        ("hashless", "HASHLESS", ["14695981039346656037", "97"], &[]), ("arrayless", "ARRAYLESS", START, &[])] {
        // Not of an address with these digits in it.
        let has = |l: &str, word: &str| l.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|part| part == word);
        for (build, program) in BOTH_CUTS {
            let Some(a) = explained(program, mode) else { return };
            // Of a result that was cut straight to 8 or 16 bits, a number of 4 bytes in between is named: the ignored row below. Here it stands only as some bytes.
            let between = matches!((mode, build), ("hashtag" | "hashsum", "debug") | ("hashslot", "optimised"));
            for number in shorter {
                if between { assert!(a.text.iter().filter(|l| has(l, number)).all(|l| l.contains(" the low ")), "{mode} {build}: {number}: {}", a.text()); }
                else { a.never_has(number, &format!("{mode} {build}")); }
            }
            assert!(!a.text().contains(" of -3750763034362895579"), "{mode} {build}: {}", a.text());
            // Two functions of one difference are one in the optimised build.
            let places: Vec<String> = [marker].into_iter().chain((mode == "endbelow" && build == "optimised").then_some("HASHLESS")).map(|m| format!("{CUTS}:{}", marker_line(CUTS, m))).collect();
            assert!(a.text.iter().any(|l| places.iter().any(|p| l.split(" on thread ").next().unwrap().trim_end_matches(':').ends_with(p.as_str()) || l.contains(&format!("{p}: ")))), "{mode} {build}: {}", a.text());
            let listed: Vec<&String> = a.text.iter().filter(|l| l.starts_with("retrace:     ") && (l.contains(" bytes at 0x") || l.contains(", an entry of "))).collect();
            assert!(listed.len() == 2 || !shorter.is_empty() && !between, "{mode} {build}: {}", a.text());
            for l in listed { assert!(words.iter().any(|word| has(l, word)) || l.contains(" of a longer value"), "{mode} {build}: {l}: {}", a.text()); }
        }
    }
}

#[test]
#[ignore = "of a 64-bit result that is cut straight to 8 or 16 bits, a number of 4 bytes in between is named, which the program never had, or optimised code reads 4 bytes of a 64-bit input"]
fn a_hash_that_was_cut_to_a_byte_names_no_number_of_four_bytes_in_between() {
    for (mode, program, number) in [("hashtag", retrace_guest::CUTS, "2596069009"), ("hashsum", retrace_guest::CUTS, "3301102108"), ("hashslot", retrace_guest::CUTS_O, "2596069104")] {
        let Some(a) = explained(program, mode) else { return };
        a.never_has(number, mode);
    }
}

/// A store that wrote more than was loaded doesn't make a part of it: two members of a struct that one register copied are two numbers, and eight bytes are eight.
#[test]
fn a_member_that_was_stored_with_others_is_a_number_of_its_own() {
    for (build, program) in BOTH_CUTS {
        for (mode, of) in [("one32", ["300", "5"]), ("inpair", ["300", "5"]), ("bothofpair", ["300", "7"]), ("bytes8", ["11", "55"])] {
            let Some(a) = explained(program, mode) else { return };
            let inputs = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap();
            let mut values: Vec<&str> = inputs.iter().map(|input| input["value"].as_str().unwrap()).collect();
            values.sort_unstable();
            assert_eq!(values, of, "{mode} {build}: {}", a.text());
            // Optimised, of two that a function was given in one register the 300 is said with a doubt.
            let doubted = build == "optimised" && matches!(mode, "inpair" | "bothofpair");
            assert!(inputs.iter().all(|input| input["of"].is_null() && input["may_be_part"].is_null() != (doubted && input["value"] == "300")), "{mode} {build}: {}", a.text());
            assert_eq!(a.text().matches("a longer value").count(), usize::from(doubted), "{mode} {build}: {}", a.text());
        }
        // A 300 and a 7 that the code has as one constant have the bits of one u64. It is not said to be a part of one, only that it may be.
        let Some(a) = explained(program, "inconst") else { return };
        let input = a.op["origin"]["steps"][0]["inputs"].as_array().unwrap().iter().find(|input| input["value"] == "300").unwrap_or_else(|| panic!("{build}: {}", a.text())).clone();
        assert!(input["of"].is_null() && !a.text().contains("the low 4 bytes of"), "{build}: {}", a.text());
        assert_eq!(a.text.iter().any(|l| l.starts_with("retrace:     300 (") && l.ends_with(", which may be part of a longer value")), input["may_be_part"] == true, "{build}: {}", a.text());
    }
}

/// `slot()` only hands on what `low()` cut, and the assert's `u32::from` only widens it: the line of `slot()` is not the cut's. The chase goes on to the sum that made 70000.
#[test]
fn a_function_that_only_hands_on_a_short_result_is_not_named_for_its_cut() {
    let debug = BOTH_CUTS[0].1;
    let Some(a) = explained(debug, "handed") else { return };
    let lines: Vec<u64> = a.lines_of_steps().concat();
    assert!(!lines.contains(&marker_line(CUTS, "HANDSLOT")), "{}", a.text());
    assert!(lines.contains(&marker_line(CUTS, "HANDFILL")) && a.says_number("30000") && a.says_number("40000"), "{}", a.text());
    // With a system call after the sum, `low()`'s load reads what was there before it: its own line.
    let Some(a) = explained(debug, "handedlate") else { return };
    let lines: Vec<u64> = a.lines_of_steps().concat();
    // The chase may stop at that load, or reach the sum: either line is right.
    assert!(!lines.contains(&marker_line(CUTS, "HANDSLOT")) && (lines.contains(&marker_line(CUTS, "HANDLOW")) || lines.contains(&marker_line(CUTS, "HANDFILL"))), "{}", a.text());
    // Two levels of handing on, where the innermost calculates: its own line.
    let Some(a) = explained(debug, "handedsum") else { return };
    let lines: Vec<u64> = a.lines_of_steps().concat();
    assert!(!lines.contains(&marker_line(CUTS, "SUMMID")) && !lines.contains(&marker_line(CUTS, "SUMSLOT")), "{}", a.text());
    assert!(lines.contains(&marker_line(CUTS, "SUMLOW")), "{}", a.text());
}

/// A function that hands on a member of what another returned: a tuple, a struct, a struct with a float, whose number comes back beside the float, and `(n, n as u16)`, of which the second
/// comes back in x1. The one that hands on is not named for the cut.
#[test]
fn a_member_that_is_handed_on_is_not_named_for_its_cut() {
    let debug = BOTH_CUTS[0].1;
    for (mode, never) in [("handfirst", "HANDFIRST"), ("handmember", "HANDMEMBER"), ("handfloat", "HANDCOUNT"), ("handpair", "HANDPAIR")] {
        let Some(a) = explained(debug, mode) else { return };
        assert!(!a.lines_of_steps().concat().contains(&marker_line(CUTS, never)) && a.says_number("4464"), "{mode}: {}", a.text());
    }
}

/// `self.checked().0 as u16` cuts on its own line, and a tuple came back to it. Its machine code is that of `self.low_high().0`, which only hands on, so that line is not said: it is right and is missing.
/// No line of `checked()`, which cut nothing, is said in its place.
#[test]
fn a_cut_of_a_member_of_what_was_returned_has_no_wrong_line() {
    let Some(a) = explained(BOTH_CUTS[0].1, "handown") else { return };
    assert!(!a.lines_of_steps().concat().contains(&(marker_line(CUTS, "HANDOWN") - 3)) && a.says_number("4464"), "{}", a.text());
}

/// `halves_of(self.whole()).1`: after the last call `x0` has the upper half, and after the call before it the whole number. That earlier call is not what brought the number: the function that
/// hands on is not named. The line of `halves_of`, which cut, may be missing.
#[test]
fn only_the_last_call_before_the_return_can_have_brought_the_number() {
    let Some(a) = explained(BOTH_CUTS[0].1, "handhalf") else { return };
    assert!(!a.lines_of_steps().concat().contains(&marker_line(CUTS, "HANDHALF")) && a.says_number("4464"), "{}", a.text());
}

/// A getter that takes a member out of a word of several: the word is no number of the program's and isn't named, and the line that took the value out of it is said all the same, with a system
/// call between the word and the getter and without one (4c).
#[test]
fn the_line_that_took_a_member_out_of_a_word_is_said() {
    let debug = BOTH_CUTS[0].1;
    for (mode, sentence, marker) in [("redlater", "10 is bits 16 to 23 of a longer value at ", "DYERED"),
                                     ("bluenow", "72 is bits 0 to 6 of a longer value at ", "DYEBLUE"), ("bluelater", "72 is bits 0 to 6 of a longer value at ", "DYEBLUE")] {
        let Some(a) = explained(debug, mode) else { return };
        assert_eq!(a.line_said(sentence), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
    let Some(a) = explained(retrace_guest::FIELDS, "tinted") else { return };
    assert_eq!(a.line_said("6 is bits 8 to 15 of a longer value at "), marker_line(RS, "GETGREEN"), "{}", a.text());
}

/// Where the member lay in memory before the last system call, nothing calculated it, and the way back to that memory goes through a getter without a cast as through a copy: the getter's line is one of
/// the program's own copies.
#[test]
fn the_getter_of_a_member_that_was_read_before_the_last_system_call_is_one_of_the_copies() {
    let (mut found, mut texts) = (Vec::new(), String::new());
    for (mode, function, marker) in [("rednow", "cuts::Dye::red", "DYERED"), ("pixelred", "cuts::Pixel::red", "PIXELRED")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        let (by, line) = (format!("retrace:   copied by {function} at "), format!("/{CUTS}:{} on thread ", marker_line(CUTS, marker)));
        found.push((mode, a.text.iter().filter(|l| l.starts_with(&by) && l.contains(&line)).count()));
        texts += &a.text();
    }
    assert_eq!(found, [("rednow", 1), ("pixelred", 1)], "{texts}");
}

/// And what stood beside it stays: the line that read the number for the word, and the read of the file. A getter with a cast has its line in the sentence of the bits, and a mask that left nothing out
/// has none.
#[test]
fn the_lines_beside_the_one_of_a_getter_stay_as_they_are() {
    let debug = BOTH_CUTS[0].1;
    let Some(a) = explained(debug, "pixelred") else { return };
    let put = format!("/{CUTS}:{})", marker_line(CUTS, "PIXELPUT"));
    assert!(a.text.iter().any(|l| l.starts_with("retrace:   left came from ") && l.contains(" (read in cuts::Pixel::new at ") && l.ends_with(&put)), "{}", a.text());
    assert!(a.text().contains("retrace:   last write: syscall read"), "{}", a.text());
    let Some(a) = explained(debug, "pixelgreen") else { return };
    assert_eq!(a.line_said("20 is bits 8 to 15 of a longer value at "), marker_line(CUTS, "PIXELGREEN"), "{}", a.text());
    assert!(!a.text().contains("retrace:   copied by cuts::Pixel::green at "), "{}", a.text());
    let Some(a) = explained(debug, "ringslot") else { return };
    assert!(!a.text().contains("retrace:   copied by cuts::ring_slot at "), "{}", a.text());
}

/// The same where the word was put together of three `u32`, so that the answer names the line that did, or where the number was too long for its member and was cut there: the line of the getter is said
/// before that one (4c). `hueblue` is some bits of a number, and what it is bits of is said as before.
#[test]
fn the_line_of_a_getter_is_said_before_the_line_that_put_the_word_together() {
    let debug = BOTH_CUTS[0].1;
    for (mode, sentence, marker) in [("huered", "10 is bits 16 to 23 of a longer value at ", "HUERED"), ("huered2", "10 is bits 16 to 23 of a longer value at ", "HUERED"),
                                     ("huegreen", "20 is bits 8 to 15 of a longer value at ", "HUEGREEN"), ("huegreen2", "20 is bits 8 to 15 of a longer value at ", "HUEGREEN"),
                                     ("tint", "132 is bits 8 to 15 of a longer value at ", "TINTREAD"), ("dayput", "8 is bits 3 to 7 of a longer value at ", "DAYREAD"),
                                     ("monthin", "4 is bits 5 to 7 of a longer value at ", "MONTH")] {
        let Some(a) = explained(debug, mode) else { return };
        assert_eq!(a.line_said(sentence), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
    // Of a member that came as a byte the answer goes on with the text that spells it, and not with the word.
    let Some(a) = explained(debug, "huebyte") else { return };
    assert_eq!(a.line_said("72 is bits 0 to 6 of a longer value at "), marker_line(CUTS, "HUEBLUE"), "{}", a.text());
    assert!(a.text().contains("72 is bits 0 to 6 of 200\n") && a.text().contains("parsed from the text \"200\""), "{}", a.text());
    let Some(a) = explained(debug, "huebytewhole") else { return };
    assert_eq!(a.line_said("20 is bits 8 to 15 of a longer value at "), marker_line(CUTS, "HUEGREEN"), "{}", a.text());
    assert!(a.text().contains("parsed from the text \"20\""), "{}", a.text());
    for mode in ["hueblue", "hueblue2"] {
        let Some(a) = explained(debug, mode) else { return };
        assert!(a.lines_about("72").contains(&marker_line(CUTS, "HUEBLUE")), "{mode}: {}", a.text());
    }
    // One line that calculates the number and takes the byte out of it gets one sentence.
    let Some(a) = explained(debug, "ononeline") else { return };
    assert!(!a.text().contains("17 is bits 8 to 15 of a longer value") || !a.text().contains("17 was computed from"), "{}", a.text());
}

/// A shift that only lays out a struct of three bytes which came in one register took nothing out for the program: no line of the function's `fn` is said for it.
#[test]
fn a_shift_that_lays_a_struct_out_is_not_a_line_of_the_programs() {
    let debug = BOTH_CUTS[0].1;
    let Some(a) = explained(debug, "patchof") else { return };
    assert!(!a.lines_of(CUTS).contains(&marker_line(CUTS, "PATCHFN")), "{}", a.text());
    let Some(a) = explained(debug, "third2") else { return };
    assert!(!a.text().contains(" is bits 16 to 23 of a longer value"), "{}", a.text());
}

/// One step gets one sentence: where the sentence with the number has the line, no other says that line of a longer value.
#[test]
fn one_step_is_said_in_one_sentence() {
    let Some(a) = explained(retrace_guest::CUTS, "blue") else { return };
    assert!(!a.text().contains("72 is bits 0 to 6 of a longer value"), "{}", a.text());
}

/// A constant below 0 in an `i16` is held against the step that had it in the 2 bytes of its type (A8).
#[test]
fn a_constant_below_0_in_a_short_type_is_not_struck() {
    let Some(a) = explained(BOTH_CUTS[0].1, "belowfield") else { return };
    assert!(!a.text().contains("does not follow"), "{}", a.text());
    assert!(a.lines_of(CUTS).contains(&marker_line(CUTS, "SHIFTSUM")), "{}", a.text());
}

/// What `>> 2` of an `i16` of -300 took bits out of is -300, never 65236 alone (A7).
#[test]
fn a_word_that_the_code_shows_to_have_a_sign_is_not_said_without_it() {
    let Some(a) = explained(BOTH_CUTS[0].1, "quarterbelow") else { return };
    for line in a.text().lines().filter(|line| !line.starts_with("retrace:   ask: ")) {
        assert!(!line.contains("65236") || line.contains("-300"), "{}", a.text());
    }
}

/// `from constants in the code` is said only where nothing else went into a number or decided it. A number from outside the code that chose one side (`seats`, `fee`) and how many arguments there are
/// (`argcount`) are not named, so the number is only said to be computed. So is one that a text of the code alone gave (`textonly`), where nothing that made it can be listed.
#[test]
fn a_number_that_something_else_decided_is_not_said_to_be_of_constants() {
    let [(_, debug), (_, optimised)] = BOTH_CUTS;
    for (program, args, value, marker) in [(debug, &["argcount"][..], "12", Some("OFARGS")), (optimised, &["seats", "5"], "37", None), (optimised, &["fee", "5"], "17", Some("FEE")),
                                           (optimised, &["textonly"], "41", Some("TEXTONLY"))] {
        let Some(a) = explained_of(program, args) else { return };
        let said: Vec<&str> = a.text.iter().filter_map(|l| l.strip_prefix(&format!("retrace:   {value} was computed"))).collect();
        assert!(matches!(said[..], [at] if at.is_empty() || at.starts_with(" at ")), "{args:?}: {}", a.text());
        if let Some(marker) = marker { assert!(a.lines_about(value).contains(&marker_line(CUTS, marker)), "{args:?}: {}", a.text()); }
        let steps = a.op["origin"]["steps"].as_array().unwrap();
        assert!(steps.iter().any(|s| s["value"] == value && s["unlisted"] == true && s["unlisted_constants"].is_null()), "{args:?}: {}", a.op);
    }
}

/// Where a sum has no room `saturating_add` leaves the most that fits, which is written nowhere in the program: the line that added is said, and no constant. One that is written there is one.
#[test]
fn the_most_that_fits_is_not_said_to_be_a_constant() {
    let debug = BOTH_CUTS[0].1;
    for (mode, value, marker) in [("topped", "255", "TOPPED"), ("topped16", "65535", "TOPPED16"), ("topped32", "4294967295", "TOPPED32")] {
        let Some(a) = explained(debug, mode) else { return };
        assert!(!a.text().contains("a constant"), "{mode}: {}", a.text());
        assert_eq!(a.line_said(&format!("{value} was computed at ")), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
    let Some(a) = explained(debug, "fullest") else { return };
    assert!(a.text().contains("255 is a constant in the code of cuts::fullest"), "{}", a.text());
    constant_at(&a, "fullest", "FULLEST");
}

/// A 0 that is the upper half of a number of the code's stands where that number is made, and not in the function that read it out of the struct.
#[test]
fn a_zero_above_a_number_of_the_codes_is_in_the_function_that_has_the_number() {
    let Some(a) = explained(BOTH_CUTS[0].1, "oneword") else { return };
    let line = format!("{CUTS}:{}", marker_line(CUTS, "INONEWORD"));
    let at = a.text.iter().position(|l| l.starts_with("retrace:   0 is a constant in the code of cuts::in_one_word at ") && l.ends_with(&line));
    assert!(at.is_some_and(|i| a.text[i + 1].starts_with("retrace:     in cuts::in_one_word on thread 0, ")), "{line}: {}", a.text());
}

/// What sscanf read out of a text is no constant, whether the two numbers are named or not.
#[test]
fn a_number_that_c_read_from_a_text_is_not_said_to_be_a_constant() {
    let [(_, debug), (_, optimised)] = BOTH_CUTS;
    for (program, mode) in [(debug, "c_meter0"), (optimised, "c_meter2")] {
        let Some(a) = explained(program, mode) else { return };
        assert!(!a.text().contains("constants in the code"), "{mode}: {}", a.text());
        assert_eq!(a.line_said("-12334 was computed"), marker_line("c/cuts_c.c", "CMETER"), "{mode}: {}", a.text());
    }
}

/// Without optimisation a number that an instruction makes has the line of its statement, as in version 0.5.2: the character of a match's arm, the 0 of an array, a price of a list in the function that panics.
#[test]
fn a_constant_has_the_line_of_its_statement_where_the_code_is_not_optimised() {
    for (mode, said, marker) in [("litgrade", "'B' is a constant in the code of cuts::grade at ", "LITGRADE"),
                                 ("litzeros", "0 is a constant in the code of cuts::transposed at ", "LITZEROS"),
                                 ("litprices", "720 is a constant in the code of cuts::dearest at ", "LITPRICES")] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        assert_eq!(a.line_said(said), marker_line(CUTS, marker), "{mode}: {}", a.text());
    }
}

/// A number that is loaded from the code's data has no line. The address of the table is made on the line of the statement before (`billed`), which has nothing to do with the number. The line of the
/// calculation stands.
#[test]
fn a_number_from_a_table_of_the_code_has_not_the_line_of_the_statement_before() {
    for (mode, entry, before, made) in [
        ("litstay", "85, a constant in the code of cuts::stay, ", "LITBILLED", "LITSTAY"),
        ("litstayread", "85, an entry of a table in the code of cuts::stay_read, chosen by 1 (8 bytes at ", "LITBILLEDREAD", "LITSTAYREAD"),
    ] {
        let Some(a) = explained(BOTH_CUTS[0].1, mode) else { return };
        let said: Vec<&String> = a.text.iter().filter(|l| l.starts_with("retrace:     85, ")).collect();
        assert!(matches!(said.as_slice(), [one] if one.starts_with(&format!("retrace:     {entry}"))), "{mode}: {}", a.text());
        assert!(!a.lines_of(CUTS).contains(&marker_line(CUTS, before)), "{mode}: {}", a.text());
        assert!(a.lines_claimed().contains(&marker_line(CUTS, made)), "{mode}: {}", a.text());
    }
}

/// The same for the numbers of a list that is handed on by reference: they are loaded in the function that adds them, and are called constants of the one that has the list, with no line.
#[test]
fn a_number_behind_a_reference_is_a_constant_without_a_line() {
    let Some(a) = explained(BOTH_CUTS[0].1, "mean") else { return };
    for number in ["4", "8"] {
        let said: Vec<&String> = a.text.iter().filter(|l| l.starts_with(&format!("retrace:     {number}, "))).collect();
        assert!(matches!(said.as_slice(), [one] if **one == format!("retrace:     {number}, a constant in the code of cuts::main")), "{}", a.text());
    }
}
