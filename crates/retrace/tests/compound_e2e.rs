//! M69: `explain` on an `assert_eq!` whose sides are values with parts: it names the first place where the two differ, with what each side has there, and
//! goes on from that place as it does from a number or a text. The programs are the modes of `retrace-guest/rs/compound.rs`; each row has the place, both
//! values and the line that made left's wrong. Without optimisation that line is the first one named that is not the assert's own copy; with it, that it
//! is named at all is asked only where `explain` gets that far.
mod util;
use serde_json::Value;

struct Answer { text: Vec<String>, operand: Value }

impl Answer {
    fn text(&self) -> String { self.text.join("\n") }

    /// The lines of the fixture that are named for what was written, copied or calculated, in their order, each once; where the store is the library's own,
    /// those of its callers.
    fn lines(&self) -> Vec<u64> {
        let own = self.lines_where(|l| !l.contains("called from"));
        if own.is_empty() { self.lines_where(|l| l.contains("called from")) } else { own }
    }

    fn lines_where(&self, is: impl Fn(&str) -> bool) -> Vec<u64> {
        let mut lines = Vec::new();
        for l in self.text.iter().skip_while(|l| !l.starts_with("retrace:   left is ")).filter(|l| is(l)) {
            for after in l.split("compound.rs:").skip(1) {
                let n = after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap();
                if !lines.contains(&n) { lines.push(n); }
            }
        }
        lines
    }
}

fn marker_line(marker: &str) -> u64 {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/rs/compound.rs")).unwrap();
    1 + source.lines().position(|l| l.ends_with(&format!("// {marker}"))).unwrap_or_else(|| panic!("no line {marker}")) as u64
}

fn explained(program: &str, mode: &str) -> Answer {
    let (run, trace) = util::record_dynamic_args(program, &[mode]);
    assert_eq!(run.code, 101, "the assert fails: {}", run.stderr);
    let debug = |extra: &[&str]| {
        let mut args = vec!["debug", trace.to_str().unwrap()];
        args.extend_from_slice(extra);
        let r = util::run_bounded(util::bin(), &args, &[], 300);
        assert_eq!(r.code, Some(0), "{}", r.stderr);
        String::from_utf8_lossy(&r.stdout).into_owned()
    };
    let text = debug(&["--script", "explain"]).lines().map(String::from).collect();
    let json: Value = serde_json::from_str(debug(&["--json", "--script", "explain"]).lines().next().unwrap()).unwrap();
    std::fs::remove_file(&trace).unwrap();
    Answer { text, operand: json["panics"][0]["operand"].clone() }
}

const BOTH: [(&str, &str); 2] = [("debug", retrace_guest::COMPOUND), ("optimised", retrace_guest::COMPOUND_O)];

/// Both builds name the place `path` with `left` and `right` in it, in the words `differs` after `it differs from right at `. The line with `marker` is named without
/// optimisation, and with it where `optimised`.
fn place(mode: &str, (path, kind): (&str, &str), (left, right): (&str, &str), differs: &str, marker: &str, optimised: bool) {
    for (build, program) in BOTH {
        let a = explained(program, mode);
        let place = &a.operand["place"];
        assert_eq!((place["path"].as_str(), place["kind"].as_str()), (Some(path), Some(kind)), "{build}: {place}\n{}", a.text());
        assert_eq!((place["left"].as_str(), place["right"].as_str()), (Some(left), Some(right)), "{build}: {place}\n{}", a.text());
        assert!(a.text.iter().any(|l| l == &format!("retrace:   it differs from right at {differs}")), "{build}:\n{}", a.text());
        assert!(!a.text().contains("watch one of its fields"), "{build}:\n{}", a.text());
        let line = marker_line(marker);
        if build == "debug" || optimised { assert!(a.lines().contains(&line), "{build}: {marker} is line {line}, and {:?} are named:\n{}", a.lines(), a.text()); }
    }
}

#[test] fn a_number_in_a_tuple() { place("tuple", ("left.1", "value"), ("7", "4"), "left.1: 7, where right has 4", "TUPLE", true); }
#[test] fn a_field_of_an_element() { place("vec", ("left[1].at.nanos", "value"), ("67", "72"), "left[1].at.nanos: 67, where right has 72", "VEC", true); }
#[test] fn a_field_of_an_element_of_a_slice() { place("slice", ("left[1].at.nanos", "value"), ("67", "72"), "left[1].at.nanos: 67, where right has 72", "VEC", true); }
#[test] fn an_element_beside_an_array() { place("array", ("left[2]", "value"), ("12", "3"), "left[2]: 12, where right has 3", "ARRAY", true); }
#[test] fn a_byte() { place("bytes", ("left[3]", "value"), ("7", "6"), "left[3]: 7, where right has 6", "BYTES", true); }
#[test] fn a_length() { place("veclen", ("left", "length"), ("2", "3"), "left: 2 elements, where right has 3", "VECLEN", false); }
#[test] fn a_text_in_a_struct() { place("text", ("left.name", "text"), ("row Zumber 1", "row number 1"), "left.name", "TEXT", true); }
#[test] fn a_text_that_was_cut() { place("prefix", ("left.name", "length"), ("5", "12"), "left.name: 5 bytes, where right has 12", "PREFIX", false); }
#[test] fn nothing_where_something_is_expected() { place("none", ("left", "variant"), ("None", "Some"), "left: None, where right has Some", "NONE", false); }
#[test] fn something_where_nothing_is_expected() { place("some", ("left", "variant"), ("Some", "None"), "left: Some, where right has None", "SOME", false); }
#[test] fn another_variant() { place("variant", ("left[2].state", "variant"), ("Waiting", "Held"), "left[2].state: Waiting, where right has Held", "VARIANT", false); }
#[test] fn a_number_in_a_variant() { place("payload", ("left[2].state.Held.times", "value"), ("8", "2"), "left[2].state.Held.times: 8, where right has 2", "PAYLOAD", true); }
#[test] fn an_enum_without_fields() { place("plain", ("left", "variant"), ("High", "Middle"), "left: High, where right has Middle", "PLAIN", false); }
#[test] fn a_value_in_a_box() { place("boxed", ("left.next.Some.value", "value"), ("42", "2"), "left.next.Some.value: 42, where right has 2", "BOXED", true); }
#[test] fn a_value_that_is_shared() { place("shared", ("left.id", "value"), ("51", "1"), "left.id: 51, where right has 1", "SHARED", true); }
#[test] fn a_float_after_two_that_are_equal() { place("float", ("left.level", "value"), ("3", "1.5"), "left.level: 3, where right has 1.5", "FLOAT", true); }
#[test] fn a_number_after_a_map_that_is_equal() { place("beside", ("left.count", "value"), ("23", "30"), "left.count: 23, where right has 30", "BESIDE", true); }

#[test] fn a_number_after_a_shared_text_and_a_shared_list_that_are_empty() { place("counted", ("left.free", "value"), ("7", "5"), "left.free: 7, where right has 5", "COUNTED", true); }
#[test] fn a_number_after_a_cow_that_owns_what_the_other_borrows() { place("cow", ("left.n", "value"), ("7", "8"), "left.n: 7, where right has 8", "COW", true); }
#[test] fn a_number_after_one_that_the_message_does_not_show() { place("hidden", ("left.n", "value"), ("41", "50"), "left.n: 41, where right has 50", "HIDDEN", true); }
#[test] fn a_number_that_was_copied_in_pieces() { place("pieces", ("left.1", "value"), ("21", "24"), "left.1: 21, where right has 24", "PIECES", true); }

/// An element of a shared list, which `memcpy` brought there in pieces, and a variant with a number below 0.
#[test]
fn places_whose_maker_is_the_assert_or_a_copy() {
    for (build, program) in BOTH {
        for (mode, path, kind, left, right) in [("rclist", "left.rows[1]", "value", "2", "3"), ("negative", "left[1]", "variant", "Failed", "Fine")] {
            let a = explained(program, mode);
            let place = &a.operand["place"];
            assert_eq!((place["path"].as_str(), place["kind"].as_str(), place["left"].as_str(), place["right"].as_str()), (Some(path), Some(kind), Some(left), Some(right)), "{build} {mode}: {place}\n{}", a.text());
            assert!(!a.text().contains("it was written in parts"), "{build} {mode}:\n{}", a.text());
        }
    }
}

/// A text behind a counted pointer, and one in a `Cow`, by the first byte that differs.
#[test]
fn texts_that_are_shared_or_borrowed() {
    for (build, program) in BOTH {
        for (mode, path, said) in [("arctext", "left.who", "; following byte 3 ('i'), the first that differs from right"), ("cowtext", "left[1]", "; following byte 4 ('d'), the first that differs from right")] {
            let a = explained(program, mode);
            let place = &a.operand["place"];
            assert_eq!((place["path"].as_str(), place["kind"].as_str()), (Some(path), Some("text")), "{build} {mode}: {place}\n{}", a.text());
            assert!(a.text.iter().any(|l| l.starts_with(&format!("retrace:   {path} is a string of 5 bytes at ")) && l.ends_with(said)), "{build} {mode}:\n{}", a.text());
        }
    }
}

/// The texts of two errors are in the code, and which of them was given is no line's calculation: the byte that differs is named.
#[test]
fn a_text_in_an_error() {
    for (build, program) in BOTH {
        let a = explained(program, "err");
        let place = &a.operand["place"];
        assert_eq!((place["path"].as_str(), place["kind"].as_str()), (Some("left.Err"), Some("text")), "{build}: {place}\n{}", a.text());
        assert!(a.text.iter().any(|l| l.starts_with("retrace:   left.Err is a string of 8 bytes at ") && l.ends_with("; following byte 4 ('l'), the first that differs from right")), "{build}:\n{}", a.text());
    }
}

/// Of a number that is too long to be watched both values are said, and where it is.
#[test]
fn a_number_of_16_bytes_is_shown() {
    for (build, program) in BOTH {
        let a = explained(program, "wide");
        assert_eq!(a.operand["place"]["path"], "left.big", "{build}:\n{}", a.text());
        assert!(a.text.iter().any(|l| l == "retrace:   it differs from right at left.big: 1180591620717411303429, where right has 1180591620717411303424"), "{build}:\n{}", a.text());
        assert!(a.text.iter().any(|l| l.starts_with("retrace:   left.big is a value of type u128 at ") && l.ends_with("watch a part of it with last-write <address> <size>, 8 bytes at the most")), "{build}:\n{}", a.text());
    }
}

/// Nothing in a map can be compared, and two equal sides have no place that differs: what is said is the type, and no place.
#[test]
fn what_can_not_be_compared_or_does_not_differ_has_no_place() {
    for (build, program) in BOTH {
        for mode in ["map", "ne", "versions"] {
            let a = explained(program, mode);
            assert!(a.operand["place"].is_null(), "{build} {mode}: {}", a.operand);
            assert!(a.text.iter().any(|l| l.starts_with("retrace:   left is a value of type ") && l.contains(": watch one of its fields with ")), "{build} {mode}:\n{}", a.text());
        }
    }
}

/// `explain <address> <type>` at the panic says of the place what `explain` says of it, whether its type or only its size is given, and leaves the cursor
/// where it was. An address that isn't there is an error.
#[test]
fn a_number_at_an_address_is_explained_as_the_place_is() {
    let (run, trace) = util::record_dynamic_args(retrace_guest::COMPOUND, &["payload"]);
    assert_eq!(run.code, 101, "{}", run.stderr);
    let debug = |script: &str| {
        let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script", script], &[], 300);
        let lines: Vec<Value> = String::from_utf8_lossy(&r.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        (r.code, lines)
    };
    let said = |j: &Value| -> Vec<String> {
        j["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).skip_while(|l| !l.starts_with("retrace:   last write: ")).filter(|l| !l.contains("   ask: "))
            .map(|l| l.replace(", the value the assert expected,", "")).collect()
    };
    let (_, whole) = debug("explain");
    let (place, at) = (&whole[0]["panics"][0]["operand"]["place"], &whole[0]["panics"][0]["position"]);
    let (address, n, k) = (place["address"].as_str().unwrap(), at[0].as_u64().unwrap(), at[1].as_u64().unwrap());
    let (code, asked) = debug(&format!("goto {n} {k}; explain {address} u16; explain {address} 2; where"));
    assert_eq!(code, Some(0));
    for (j, size_only) in [(&asked[1], false), (&asked[2], true)] {
        assert_eq!((j["value"].as_str(), j["size"].as_u64(), j["type"].is_null()), (Some("8"), Some(2), size_only), "{j}");
        // The chase from the address goes on past the number that the assert expected.
        let (here, there) = (said(j), said(&whole[0]));
        assert!(!there.is_empty() && here.starts_with(&there), "{here:#?}\n{there:#?}");
        assert_eq!(j["last_write"]["line"].as_u64(), Some(marker_line("PAYLOAD")), "{j}");
    }
    assert_eq!(asked[3]["position"], *at);
    let (code, none) = debug(&format!("goto {n} {k}; explain 0x10 4"));
    assert!(code != Some(0) && none[1]["error"].as_str().is_some_and(|e| e.contains("0x10 is not readable here")), "{none:?}");
    std::fs::remove_file(&trace).unwrap();
}

/// M68: where millions of instructions lie behind the cursor with no system call in them, the writes that are met backwards are those met forwards, in the
/// other order, each at the same position; and `explain` names the last one.
#[test]
fn writes_on_a_long_way_are_met_backwards_as_they_are_forwards() {
    let (run, trace) = util::record_dynamic_args(retrace_guest::COMPOUND, &["late"]);
    assert_eq!(run.code, 101, "{}", run.stderr);
    let debug = |script: &str| -> Vec<Value> {
        let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script", script], &[], 300);
        String::from_utf8_lossy(&r.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    };
    let operand = &debug("explain")[0]["panics"][0]["operand"];
    assert_eq!((operand["place"]["path"].as_str(), operand["place"]["left"].as_str()), (Some("left.1"), Some("34")), "{operand}");
    assert_eq!(operand["last_write"]["line"].as_u64(), Some(marker_line("LATE")), "{operand}");
    // The cursor is farther behind the write, and the write from the start, than two places that are kept lie from one another (4,000,000 steps).
    let (n, k) = (operand["last_write"]["position"][0].as_u64().unwrap(), operand["last_write"]["position"][1].as_u64().unwrap());
    let at = (n, k + 5_000_000);
    assert!(k > 4_000_000, "{k}");

    let address = operand["place"]["address"].as_str().unwrap();
    let met = |script: String| -> Vec<(u64, u64)> {
        debug(&script).iter().filter(|j| j["command"] == "where").map(|j| (j["position"][0].as_u64().unwrap(), j["position"][1].as_u64().unwrap())).take_while(|&p| p < at).collect()
    };
    let forwards = met(format!("goto {} 0; watch {address} 4{}", at.0, "; continue; where".repeat(20)));
    let mut backwards = met(format!("goto {} {}; watch {address} 4{}", at.0, at.1, "; reverse-continue; where".repeat(forwards.len())));
    backwards.reverse();
    // What `regs` shows at a position is the same whichever way the debugger came there.
    let regs = |before: String| debug(&format!("{before}goto {} {}; regs", at.0, at.1 - 400_000)).last().unwrap()["output"].clone();
    assert_eq!(regs(String::new()), regs(format!("goto {} {}; watch {address} 4; reverse-continue; ", at.0, at.1)));
    assert!(forwards.len() >= 2 && forwards.last() == Some(&(n, k)), "{forwards:?}");
    assert_eq!(backwards, forwards);
    std::fs::remove_file(&trace).unwrap();
}
