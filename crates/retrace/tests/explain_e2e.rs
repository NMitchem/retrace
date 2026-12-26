//! M62 T3: `explain`, a failure's cause in one command. On the ledger's failing test it must name the bad store's
//! file and line (the operand's type comes from lldb on the recorded program), say when the left operand is only
//! a temporary computed on the assert line, and on a crash name the signal, the fault address and frame 0.
//! The cargo fixtures skip loudly without cargo, the operand's type without lldb.
mod util;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use util::cargo::{cargo_path, copy_fixture, readme_recipe_in, saved_after_running, cargo_in, GETTER_BAD_STORE, GETTER_MANIFEST, LEDGER_BAD_STORE, LEDGER_MANIFEST};

fn debug(trace: &str, extra: &[&str]) -> (i32, String, String) {
    let mut args = vec!["debug", trace];
    args.extend_from_slice(extra);
    let r = util::run_bounded(util::bin(), &args, &[], 300);
    (r.code.unwrap_or(-1), String::from_utf8_lossy(&r.stdout).into_owned(), r.stderr)
}

fn lldb_runs() -> bool {
    Command::new("/usr/bin/lldb").arg("--version").stdin(Stdio::null()).output().ok()
        .is_some_and(|o| o.status.success() && o.stdout.starts_with(b"lldb-"))
}

fn skip(name: &str) -> bool {
    if cargo_path().is_none() || !lldb_runs() {
        util::announce(&format!("SKIPPED {name}: cargo or lldb did not run. This gate did NOT run."));
        return true;
    }
    false
}

fn ledger() -> &'static str {
    static T: OnceLock<String> = OnceLock::new();
    T.get_or_init(|| {
        let dir = copy_fixture(LEDGER_MANIFEST, "explain-ledger");
        let (code, out) = readme_recipe_in(&dir, &[]);
        assert_eq!(code, Some(101), "cargo's failing exit:\n{out}");
        let pairs = saved_after_running(&out);
        let (_, saved) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
        saved.clone()
    })
}

fn line_of(file: &str, text: &str) -> u64 {
    let src = std::fs::read_to_string(Path::new(LEDGER_MANIFEST).parent().unwrap().join("src").join(file)).unwrap();
    1 + src.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} not in {file}")) as u64
}

#[test]
fn explain_names_the_bad_store() {
    if skip("explain_names_the_bad_store") { return; }
    let (code, out, err) = debug(ledger(), &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let want = format!("fees.rs:{}", line_of("fees.rs", LEDGER_BAD_STORE));
    assert!(out.contains(&want), "the store {want}:\n{out}");
    assert!(out.contains("lib.rs:"), "the panicking test's line:\n{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   ask: retrace debug ")), "an ask line:\n{out}");
    assert!(out.lines().filter(|l| !l.starts_with("> ")).all(|l| l.starts_with("retrace:")), "every line starts retrace::\n{out}");
}

#[test]
fn explain_json_has_the_operand() {
    if skip("explain_json_has_the_operand") { return; }
    let (code, out, err) = debug(ledger(), &["--json", "--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let o: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(o["command"], "explain", "{o}");
    assert_eq!(o["ok"], true, "{o}");
    assert_eq!(o["ending"]["kind"], "exit", "{o}");
    let op = &o["panics"][0]["operand"];
    assert_eq!(op["type"], "i64", "{o}");
    assert_eq!(op["size"], 8, "{o}");
    assert_eq!(op["last_write"]["found"], true, "{o}");
    assert!(op["last_write"]["file"].as_str().unwrap().ends_with("fees.rs"), "{o}");
    assert_eq!(op["last_write"]["line"].as_u64(), Some(line_of("fees.rs", LEDGER_BAD_STORE)), "{o}");
    assert!(op.get("temporary").is_none() || op["temporary"] == false, "{o}");
    assert!(o["ask"].as_str().unwrap().contains("goto "), "{o}");
}

#[test]
fn explain_on_a_crash() {
    let (rec, trace) = util::record_dynamic(retrace_guest::CRASHY);
    assert_eq!(rec.code, 139, "record: {}", rec.stderr);
    util::discover_crashy_addrs(&trace);
    let (code, out, err) = debug(trace.to_str().unwrap(), &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("SIGSEGV") && out.contains("0x4000dead0000"), "{out}");
    assert!(out.contains("#0 ") && out.contains("_main"), "frame 0:\n{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   ask: retrace debug ") && l.contains("bt")), "{out}");
}

/// A scratch crate whose failing assert adds 0 to what it compares: its left operand is a temporary, written on the assert's own line. Adding 0 computed nothing, so no
/// line is said to have computed it there: it came from the balance, and the answer goes on to the line that made the 99, 0 + 500 - (400 + 1), and to what it was made of.
#[test]
fn explain_says_a_temporary_is_a_temporary() {
    if skip("explain_says_a_temporary_is_a_temporary") { return; }
    let dir = copy_fixture(LEDGER_MANIFEST, "explain-temp");
    let lib = dir.join("src/lib.rs");
    let src = std::fs::read_to_string(&lib).unwrap();
    let edited = src.replace("assert_eq!(l.balance, 100);", "assert_eq!(l.balance + 0, 100);");
    assert_ne!(src, edited, "the fixture's assert moved");
    std::fs::write(&lib, edited).unwrap();
    let (code, out) = readme_recipe_in(&dir, &[]);
    assert_eq!(code, Some(101), "{out}");
    let pairs = saved_after_running(&out);
    let (_, trace) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
    let (code, text, err) = debug(trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    // It was read in the test itself, on the assert's line.
    assert!(text.lines().any(|l| l.starts_with("retrace:   left came from ") && l.contains("tests::settling_four_hundred_leaves_the_rest at ") && l.ends_with("lib.rs:63)")), "{text}");
    assert!(!text.contains("computed in "), "{text}");
    let (made, bad) = (" was computed from ", format!("fees.rs:{}:", line_of("fees.rs", LEDGER_BAD_STORE)));
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| l.contains(made)).unwrap_or_else(|| panic!("nothing was computed:\n{text}"));
    assert_eq!(text.matches(made).count(), 1, "adding 0 is no step:\n{text}");
    assert!(lines[at].starts_with("retrace:   99 was computed from 4 values at ") && lines[at].ends_with(&bad), "{text}");
    let test = "tests::settling_four_hundred_leaves_the_rest";
    let parts = [("0", "Ledger::new"), ("500", test), ("400", test), ("1", "fees::fee_for")].map(|(value, function)| format!("retrace:     {value}, a constant in the code of ledger::{function}"));
    assert_eq!(lines[at + 1..at + 4], parts[..3], "{text}");
    // The 1 of the fee has the line that wrote it.
    let line = format!("fees.rs:{}", line_of("fees.rs", "// ONEFEE"));
    assert!(lines[at + 4].starts_with(&format!("{} at ", parts[3])) && lines[at + 4].ends_with(&line), "{line}:\n{text}");
    assert!(lines[at + 5].starts_with("retrace:     in ledger::fees::charge on thread "), "{text}");
    let (_, js, _) = debug(trace, &["--json", "--script", "explain"]);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    assert_eq!(o["panics"][0]["operand"]["origin"]["last_write"]["line"].as_u64(), Some(line_of("fees.rs", LEDGER_BAD_STORE)), "{o}");
}

/// A panic with no assert operands (`assert!` with a message): the panic, its frame and the ask line still print.
#[test]
fn explain_a_panic_without_operands() {
    if skip("explain_a_panic_without_operands") { return; }
    let dir = copy_fixture(LEDGER_MANIFEST, "explain-plain");
    let lib = dir.join("src/lib.rs");
    let src = std::fs::read_to_string(&lib).unwrap();
    let edited = src.replace("assert_eq!(l.balance, 100);", "assert!(l.balance == 100, \"balance wrong\");");
    assert_ne!(src, edited, "the fixture's assert moved");
    std::fs::write(&lib, edited).unwrap();
    let (code, out) = readme_recipe_in(&dir, &[]);
    assert_eq!(code, Some(101), "{out}");
    let pairs = saved_after_running(&out);
    let (_, trace) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
    let (code, text, err) = debug(trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    assert!(text.contains("retrace: panic on thread "), "{text}");
    assert!(text.contains("retrace:   in ledger::tests::settling_four_hundred_leaves_the_rest at ") && text.contains("lib.rs:"), "{text}");
    assert!(!text.contains("left is a value"), "no operand: {text}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   ask: retrace debug ")), "{text}");
}

/// The getter fixture's failing test `name`, recorded alone: its trace.
fn getter_trace(name: &str) -> String {
    let dir = copy_fixture(GETTER_MANIFEST, &format!("explain-{name}"));
    let (code, out) = cargo_in(&dir, &["test", "--offline", "--no-fail-fast", "--lib", "--", name], &[]);
    assert_eq!(code, Some(101), "cargo's failing exit:\n{out}");
    let pairs = saved_after_running(&out);
    let (_, saved) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
    saved.clone()
}

fn getter_line(file: &str, text: &str) -> u64 {
    let src = std::fs::read_to_string(Path::new(GETTER_MANIFEST).parent().unwrap().join("src").join(file)).unwrap();
    1 + src.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text} not in {file}")) as u64
}

/// `assert_eq!(acct.balance(), 100)`: the left operand is the getter's result, a temporary stored on the assert's
/// own line. explain follows it to the field it was read from and names the store that wrote that field.
#[test]
fn explain_follows_a_getter() {
    if skip("explain_follows_a_getter") { return; }
    let trace = getter_trace("getter_fails");
    // The runner kills explain at 60 s: with the chase it must finish well inside that (bounded at 45 s here).
    let r = util::run_bounded(util::bin(), &["debug", &trace, "--script", "explain"], &[], 45);
    assert_eq!(r.code, Some(0), "explain within 45 s: {}", r.stderr);
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    let want = format!("fees.rs:{}", getter_line("fees.rs", GETTER_BAD_STORE));
    assert!(out.contains("left came from 0x"), "{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   last write: ") && l.contains(&want)), "the writer {want}:\n{out}");
    assert!(!out.contains("computed on the assert line") && !out.contains("that the assert line itself stored"), "{out}");
    let (_, js, _) = debug(&trace, &["--json", "--script", "explain"]);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let op = &o["panics"][0]["operand"];
    assert_eq!(op["temporary"], true, "{o}");
    assert_eq!(op["origin"]["last_write"]["found"], true, "{o}");
    assert_eq!(op["origin"]["last_write"]["line"].as_u64(), Some(getter_line("fees.rs", GETTER_BAD_STORE)), "{o}");
    assert!(op["origin"]["load"]["function"].is_string(), "{o}");
    assert!(op["origin"]["address"].as_str().unwrap().starts_with("0x"), "{o}");
}

/// `let snap = make_and_charge(); assert_eq!(snap.balance, 100)`: the struct was moved by `memcpy`, so the last
/// write to the operand is the copy. explain follows the copy back to the store in `charge`.
#[test]
fn explain_follows_a_move() {
    if skip("explain_follows_a_move") { return; }
    let trace = getter_trace("moved_fails");
    let (code, out, err) = debug(&trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let want = format!("fees.rs:{}", getter_line("fees.rs", GETTER_BAD_STORE));
    assert!(out.lines().any(|l| l.starts_with("retrace:   last write: ") && l.contains(&want)), "the writer {want}:\n{out}");
    assert!(!out.contains("could not follow it further"), "{out}");
    let (_, js, _) = debug(&trace, &["--json", "--script", "explain"]);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let op = &o["panics"][0]["operand"];
    assert_eq!(op["origin"]["last_write"]["line"].as_u64(), Some(getter_line("fees.rs", GETTER_BAD_STORE)), "{o}");
}

/// The getter fixture with `edit` applied to its lib.rs, its test `name` recorded: the trace.
fn edited_getter_trace(name: &str, from: &str, to: &str) -> String {
    let dir = copy_fixture(GETTER_MANIFEST, &format!("explain-edit-{name}"));
    let lib = dir.join("src/lib.rs");
    let src = std::fs::read_to_string(&lib).unwrap();
    let edited = src.replace(from, to);
    assert_ne!(src, edited, "the fixture's text moved");
    std::fs::write(&lib, edited).unwrap();
    let (code, out) = cargo_in(&dir, &["test", "--offline", "--no-fail-fast", "--lib", "--", name], &[]);
    assert_eq!(code, Some(101), "cargo's failing exit:\n{out}");
    let pairs = saved_after_running(&out);
    let (_, saved) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
    saved.clone()
}

/// A number held in a register while a loop runs, more instructions than the longest window `explain` makes: the chase gives up with a line saying
/// so, and keeps what it already said. It does so within seconds.
#[test]
fn explain_gives_up_far_into_the_run() {
    if skip("explain_gives_up_far_into_the_run") { return; }
    let trace = edited_getter_trace("getter_fails", "        assert_eq!(acct.balance(), 100);",
        "        let mut total = 0u64;\n        \
        unsafe { std::arch::asm!(\"mov {a}, #93\", \"2:\", \"add {i}, {i}, #1\", \"cmp {i}, #44, lsl #12\", \"b.lo 2b\", \"add {v}, {a}, #6\", \"str {v}, [{p}]\",
            a = out(reg) _, i = inout(reg) 0u64 => _, v = out(reg) _, p = in(reg) &mut total) };\n        \
        assert_eq!(total, 100);");
    let r = util::run_bounded(util::bin(), &["debug", &trace, "--script", "explain"], &[], 55);
    assert_eq!(r.code, Some(0), "explain within 55 s: {}", r.stderr);
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    assert!(out.lines().any(|l| l.starts_with("retrace:   could not follow it further: too far into the run (")), "{out}");
    assert!(out.contains("retrace:   left is an integer at 0x"), "the earlier lines stay:\n{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   last write: ")), "{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   ask: retrace debug ")), "{out}");
}

/// What `explain` says of a test with `body`, which it has a minute for: in these rows something was asked again for every number of a loop.
fn within_a_minute(body: &str) -> String {
    let trace = edited_getter_trace("getter_fails", "        assert_eq!(acct.balance(), 100);", body);
    let r = util::run_bounded(util::bin(), &["debug", &trace, "--script", "explain"], &[], 60);
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    assert_eq!(r.code, Some(0), "explain within 60 s: {}\n{out}", r.stderr);
    out
}

/// A checksum with a table: every entry was chosen by the one before it.
#[test]
fn a_checksum_with_a_table_is_answered_within_a_minute() {
    if skip("a_checksum_with_a_table_is_answered_within_a_minute") { return; }
    let table: Vec<u32> = (0..256u32).map(|n| (0..8).fold(n, |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })).collect();
    let crc = !(0..300u32).map(|i| (i * 7 + 13) as u8).fold(!0u32, |c, b| table[((c ^ u32::from(b)) & 0xff) as usize] ^ c >> 8);
    let out = within_a_minute("        static TABLE: [u32; 256] = { let (mut of, mut n) = ([0; 256], 0); while n < 256 { let (mut c, mut k) = (n as u32, 0); \
        while k < 8 { c = if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }; k += 1; } of[n] = c; n += 1; } of };\n        \
        let bytes: Vec<u8> = (0..300u32).map(|i| (i * 7 + 13) as u8).collect();\n        \
        let _ = std::fs::metadata(\".\");\n        \
        #[inline(never)] fn crc_of(data: &[u8]) -> u32 { let mut c = !0u32; for &b in data { c = TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8); } !c }\n        \
        assert_eq!(crc_of(&bytes), 1);");
    assert!(out.lines().any(|l| l.starts_with(&format!("retrace:   {crc} was computed from 4 values"))), "{crc}\n{out}");
}

/// The sum of a byte of each word of an array in a static, filled before a system call: of every entry it was asked by a search of the recording whether anything had written it, and whether the
/// word that the byte is a part of was one number. That used up the steps that the sum itself needs (`BESIDE_SEARCHES`).
#[test]
fn a_sum_over_an_array_in_a_static_names_its_values() {
    if skip("a_sum_over_an_array_in_a_static_names_its_values") { return; }
    let out = within_a_minute("        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};\n        \
        static PIXELS: [AtomicU32; 150] = [const { AtomicU32::new(0) }; 150];\n        \
        for (i, pixel) in PIXELS.iter().enumerate() { pixel.store(0x4000_0005 | (1 + i as u32 % 7) << 8, Relaxed); }\n        \
        let _ = std::fs::metadata(\".\");\n        \
        let mut sum = 0;\n        \
        for pixel in &PIXELS { sum += pixel.load(Relaxed) >> 8 & 0xff; }\n        \
        assert_eq!(sum, 100);");
    assert!(out.lines().any(|l| l.starts_with("retrace:   594 was computed from 150 values")), "{out}");
}

/// Three tests that fail alike, each with a loop of 100,000 instructions before the store it asserts on, and a budget, set by the seam, that the first
/// one's chase nearly spends: the first is answered in full, and the others have their panic, operand and last write, which are never refused, and
/// say why their chase did not go on.
#[test]
fn the_first_of_three_panics_is_answered_in_full() {
    if skip("the_first_of_three_panics_is_answered_in_full") { return; }
    let test = |name: &str| format!("    #[test]\n    fn {name}() {{\n        \
        unsafe {{ std::arch::asm!(\"2:\", \"add {{i}}, {{i}}, #1\", \"cmp {{i}}, #8, lsl #12\", \"b.lo 2b\", i = inout(reg) 0u64 => _) }};\n        \
        let mut acct = Account::new(500);\n        fees::charge(&mut acct, 400);\n        assert_eq!(acct.balance, 100);\n    }}\n");
    let module = format!("#[cfg(test)]\nmod slow {{\n    use super::*;\n{}{}{}}}\n#[cfg(test)]\nmod tests {{", test("slow_a"), test("slow_b"), test("slow_c"));
    let dir = copy_fixture(GETTER_MANIFEST, "explain-three");
    let lib = dir.join("src/lib.rs");
    let src = std::fs::read_to_string(&lib).unwrap();
    let edited = src.replace("#[cfg(test)]\nmod tests {", &module);
    assert_ne!(src, edited, "the fixture's text moved");
    std::fs::write(&lib, edited).unwrap();
    let (code, out) = cargo_in(&dir, &["test", "--offline", "--no-fail-fast", "--lib", "--", "slow", "--test-threads=1"], &[]);
    assert_eq!(code, Some(101), "cargo's failing exit:\n{out}");
    let pairs = saved_after_running(&out);
    let (_, trace) = pairs.iter().find(|(r, _)| r.contains("unittests")).unwrap_or_else(|| panic!("{pairs:?}\n{out}"));
    let r = util::run_bounded(util::bin(), &["debug", trace, "--script", "explain"], &[("RETRACE_EXPLAIN_STEPS", "150000")], 200);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let text = String::from_utf8_lossy(&r.stdout).into_owned();
    let blocks: Vec<&str> = text.split("retrace: panic on thread ").skip(1).collect();
    assert_eq!(blocks.len(), 3, "{text}");
    let want = format!("fees.rs:{}", getter_line("fees.rs", GETTER_BAD_STORE));
    for (i, block) in blocks.iter().enumerate() {
        for line in ["retrace:   in getter::slow::slow_", "retrace:   left is a value of type i64 at 0x"] {
            assert!(block.lines().any(|l| l.starts_with(line)), "panic {i} has `{line}`:\n{text}");
        }
        let count = |start: &str| block.lines().filter(|l| l.starts_with(start)).count();
        let written = block.lines().filter(|l| l.starts_with("retrace:   last write: ") && l.contains(&want)).count();
        let stopped = count("retrace:   could not follow it further: too far into the run (");
        assert_eq!((written, stopped), (1, usize::from(i > 0)), "panic {i}:\n{text}");
        assert_eq!(count("retrace:   could not find the last write"), 0, "panic {i}:\n{text}");
        if i == 0 { assert!(block.contains("retrace:   99 was computed from 3 values at "), "{text}"); }
    }
}

/// A budget that the operand's first copy spends, in a program that relays the value through its own connections: the search at the relay is
/// refused, and the chase stops with a line saying so, where it used to end the command as a bug of retrace's would. The budget is the least that
/// gets the chase's first window made.
#[test]
fn a_budget_spent_at_a_relay_in_the_program_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED a_budget_spent_at_a_relay_in_the_program: lldb did not run. This gate did NOT run."); }
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCPCHASE, &["relay"]);
    assert_eq!(rec.code, 101, "record: {}", rec.stderr);
    let trace = trace.to_str().unwrap();
    let text = util::explain_under(trace, 500);
    let at = text.iter().position(|l| l.starts_with("retrace:   last write: tcpchase::main at ")).unwrap_or_else(|| panic!("{}", text.join("\n")));
    assert!(text[at..].iter().any(|l| l.starts_with(util::TOO_FAR_LINE)), "{}", text.join("\n"));
    assert!(!text.iter().any(|l| l.starts_with("retrace:   received from ")), "{}", text.join("\n"));
    let _ = std::fs::remove_file(trace);
}

/// The program's own copy (`snapshot` copies the balance field by field): its line is printed before the origin,
/// and the chase goes on to the store in `charge`.
#[test]
fn explain_names_a_user_copy() {
    if skip("explain_names_a_user_copy") { return; }
    let trace = edited_getter_trace("moved_fails", "let snap = make_and_charge();", "let snap = make_and_charge().snapshot();");
    let (code, out, err) = debug(&trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let copy = getter_line("account.rs", "Account { balance: self.balance, history: self.history, pending: self.pending }");
    let want = format!("fees.rs:{}", getter_line("fees.rs", GETTER_BAD_STORE));
    assert!(out.lines().any(|l| l.starts_with("retrace:   copied by ") && l.contains(&format!("account.rs:{copy}"))), "the copy {copy}:\n{out}");
    assert!(out.lines().any(|l| l.starts_with("retrace:   last write: ") && l.contains(&want)), "the writer {want}:\n{out}");
}

/// 99 is what 500, 400 and a fee of 1 made: `out` lists the three after the line that computed it, `at` (`FILE:LINE`), each with the function whose code
/// it is in (`amount`, that of the first two), and the JSON has the same. Neither says which of them is wrong, or names a line for a constant.
fn made_of_three_constants(out: &str, op: &serde_json::Value, at: &str, amount: &str) {
    let steps = op["origin"]["steps"].as_array().unwrap_or_else(|| panic!("no steps: {op}"));
    let [step] = steps.as_slice() else { panic!("one step: {op}") };
    assert_eq!((step["kind"].as_str(), step["value"].as_str()), (Some("computed"), Some("99")), "{step}");
    let inputs = step["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 3, "{step}");
    let lines: Vec<&str> = out.lines().collect();
    let head = lines.iter().position(|l| l.starts_with("retrace:   99 was computed from 3 values at ") && l.ends_with(&format!("{at}:"))).unwrap_or_else(|| panic!("no list at {at}:\n{out}"));
    for (i, (value, function)) in [("500", amount), ("400", amount), ("1", "getter::fees::fee_for")].into_iter().enumerate() {
        assert_eq!(inputs[i], serde_json::json!({"constant": true, "value": value, "expected": false, "function": function}), "{step}");
        // The 1 of the fee has the line that wrote it.
        let said = format!("retrace:     {value}, a constant in the code of {function}");
        if value != "1" { assert_eq!(lines[head + 1 + i], said, "{out}"); continue; }
        let line = format!("fees.rs:{}", getter_line("fees.rs", "// ONEFEE"));
        assert!(lines[head + 1 + i].starts_with(&format!("{said} at ")) && lines[head + 1 + i].ends_with(&line), "{said} at {line}:\n{out}");
    }
}

/// The wrong arithmetic is on its own line inside a struct literal that starts on an earlier one, so the compiler
/// attributes the field's store to the literal's first line. explain names the line that computed the value.
#[test]
fn explain_names_where_a_stored_value_was_computed() {
    if skip("explain_names_where_a_stored_value_was_computed") { return; }
    let trace = getter_trace("literal_fails");
    let (code, out, err) = debug(&trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let want = format!("fees.rs:{}", getter_line("fees.rs", "balance: acct.balance - amount - fee,"));
    assert!(out.lines().any(|l| l.starts_with("retrace:     computed at ") && l.ends_with(&want)), "computed at {want}:\n{out}");
    let (_, js, _) = debug(&trace, &["--json", "--script", "explain"]);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let lw = &o["panics"][0]["operand"]["origin"]["last_write"];
    let lw = if lw.is_null() { &o["panics"][0]["operand"]["last_write"] } else { lw };
    assert_eq!(lw["computed"]["line"].as_u64(), Some(getter_line("fees.rs", "balance: acct.balance - amount - fee,")), "{o}");
    made_of_three_constants(&out, &o["panics"][0]["operand"], &want, "getter::tests::literal_fails");
}

/// A multi-line `assert_eq!` on a getter that returns a sum: the sum was computed inside the getter, a different
/// function from the one that stored it, and explain names that function and line. What the getter adds is 0, so the 99 was made before, in `charge`.
#[test]
fn explain_names_the_callee_that_computed_a_value() {
    if skip("explain_names_the_callee_that_computed_a_value") { return; }
    let trace = getter_trace("total_fails");
    let (code, out, err) = debug(&trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let at = format!("account.rs:{}", getter_line("account.rs", "self.balance + self.pending"));
    assert!(out.lines().any(|l| l.starts_with("retrace:     computed in ") && l.contains("total") && l.ends_with(&at)), "computed in total at {at}:\n{out}");
    let (_, js, _) = debug(&trace, &["--json", "--script", "explain"]);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let op = &o["panics"][0]["operand"];
    let lw = if op["origin"]["last_write"].is_null() { &op["last_write"] } else { &op["origin"]["last_write"] };
    assert!(lw["computed"]["function"].as_str().unwrap().contains("total"), "{o}");
    made_of_three_constants(&out, op, &format!("fees.rs:{}", getter_line("fees.rs", GETTER_BAD_STORE)), "getter::tests::total_fails");
}

/// The counter was bumped by `fetch_add` (an atomic that is not a decoded store) in another function; the older
/// `AtomicU64::new(0)` in the test's own frame must not be named as the origin of the 2.
#[test]
fn explain_does_not_skip_an_atomic_write() {
    if skip("explain_does_not_skip_an_atomic_write") { return; }
    let trace = getter_trace("atomic_fails");
    let (code, out, err) = debug(&trace, &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let new = getter_line("lib.rs", "AtomicU64::new(0)");
    let bump = getter_line("counter.rs", "c.fetch_add(1, Ordering::Relaxed)");
    assert!(!out.contains(&format!("lib.rs:{new}")) || out.contains("last write"), "must not name the constructor as the origin:\n{out}");
    assert!(out.contains(&format!("counter.rs:{bump}")), "the fetch_add line {bump}:\n{out}");
}

/// A `String` operand with no sockets: its first differing byte is followed to the `push_str` of the wrong literal.
#[test]
fn explain_follows_a_string_operand() {
    if !lldb_runs() { util::announce("SKIPPED explain_follows_a_string_operand: lldb did not run. This gate did NOT run."); return; }
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCPCHASE, &["plain"]);
    assert_eq!(rec.code, 101, "record: {}", rec.stderr);
    let (code, out, err) = debug(trace.to_str().unwrap(), &["--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/tcpchase.rs")).unwrap();
    let wrong = 1 + src.lines().position(|l| l.contains("// WRONG")).unwrap();
    assert!(out.lines().any(|l| l.starts_with("retrace:   left is a string of 6 bytes at ") && l.contains("following byte 3 ('X')")), "the string line:\n{out}");
    assert!(out.contains(&format!("tcpchase.rs:{wrong}")), "the marked line {wrong}:\n{out}");
    let _ = std::fs::remove_file(&trace);
}

/// `explain`'s operand for `tcpchase <mode>`, whose assert fails, and its text.
fn tcpchase(mode: &str) -> (serde_json::Value, String) {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCPCHASE, &mode.split(' ').collect::<Vec<_>>());
    assert_eq!(rec.code, 101, "record: {}", rec.stderr);
    let (code, js, err) = debug(trace.to_str().unwrap(), &["--json", "--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let _ = std::fs::remove_file(&trace);
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let text = o["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect::<Vec<_>>().join("\n");
    (o["panics"][0]["operand"].clone(), text)
}

/// The line of tcpchase.rs that ends with `marker`.
fn tcpchase_line(marker: &str) -> u64 {
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/tcpchase.rs")).unwrap();
    1 + src.lines().position(|l| l.ends_with(marker)).unwrap_or_else(|| panic!("{marker} not in tcpchase.rs")) as u64
}

/// A literal is copied by `memmove`, which steps through a short one, and reads the last bytes of a long one at an address that it makes of the copy's length:
/// the address of the wrong byte is the literal's plus a number that came from there. The length is no index into a table, and the answer stays the line that
/// copied the literal.
#[test]
fn a_literals_length_is_not_an_index() {
    if !lldb_runs() { util::announce("SKIPPED a_literals_length_is_not_an_index: lldb did not run. This gate did NOT run."); return; }
    for (mode, marker) in [("plain", "// WRONG"), ("tail", "// WRONGTAIL")] {
        let (op, _) = tcpchase(mode);
        let origin = &op["origin"];
        assert_eq!(origin["load"]["function"], "_platform_memmove", "the copy that this is about: {origin}");
        let copies = origin["copies"].as_array().unwrap_or_else(|| panic!("no copies: {origin}"));
        assert_eq!(copies.last().unwrap()["line"].as_u64(), Some(tcpchase_line(marker)), "{origin}");
        assert_eq!(origin["last_write"]["found"], false, "the literal: {origin}");
        for key in ["steps", "stopped", "stopped_at"] { assert!(origin.get(key).is_none(), "{mode}: {key}: {origin}"); }
    }
}

/// A copy of 100,000 bytes runs more instructions than a window holds, so the window is made longer until it has the call, whose second argument says that the
/// byte is in the program's data.
#[test]
fn a_byte_at_the_end_of_a_long_copy_is_the_programs_constant() {
    if !lldb_runs() { util::announce("SKIPPED a_byte_at_the_end_of_a_long_copy_is_the_programs_constant: lldb did not run. This gate did NOT run."); return; }
    let (op, text) = tcpchase("block");
    let [step] = op["origin"]["steps"].as_array().unwrap_or_else(|| panic!("no steps:\n{text}")).as_slice() else { panic!("one step:\n{text}") };
    assert_eq!((step["kind"].as_str(), step["value"].as_str()), (Some("constant"), Some("9")), "{step}");
    assert_eq!((step["function"].as_str(), step["read_in"].as_str(), &step["lines"]), (Some("tcpchase::main"), Some("_platform_memmove"), &serde_json::json!([])), "{step}");
    assert!(text.lines().any(|l| l == "retrace:   9 is in a block of constants in the code of tcpchase::main"), "{text}");
    let copied = format!("tcpchase.rs:{} on thread 0, (", tcpchase_line("// BLOCK"));
    assert!(text.lines().any(|l| l.starts_with("retrace:   copied by tcpchase::main at ") && l.contains(&copied)), "{text}");
}

/// The byte is one of the program's constants whichever of the C library's functions that copy a string copied it. They read sixteen bytes at a time, and which of
/// those are one constant is not known.
#[test]
fn a_byte_copied_by_the_c_library_is_the_programs_constant() {
    if !lldb_runs() { util::announce("SKIPPED a_byte_copied_by_the_c_library_is_the_programs_constant: lldb did not run. This gate did NOT run."); return; }
    for function in ["strcpy", "strncpy", "strlcpy", "memccpy"] {
        let (op, text) = tcpchase(&format!("copied {function}"));
        assert_eq!(steps_of(&op), ["constant 88"], "{function}:\n{text}");
        assert!(text.lines().any(|l| l == "retrace:   88 is in a block of constants in the code of tcpchase::main"), "{function}:\n{text}");
        let step = &op["origin"]["steps"][0];
        assert_eq!((step["function"].as_str(), step["read_in"].as_str()), (Some("tcpchase::main"), Some(format!("_platform_{function}").as_str())), "{step}");
        let copied = format!("tcpchase.rs:{} on thread 0, (", tcpchase_line("// COPIED"));
        assert!(text.lines().any(|l| l.starts_with("retrace:   copied by tcpchase::copy_by at ") && l.contains(&copied)), "{function}:\n{text}");
    }
}

/// The same copy into memory that a system call gave in between: the data's address was put away before the call and read back after it, and the chase does
/// not go after an address. It says what it knows: the line that copied the byte, and that the byte is a constant, as it is in the program's code. Which function has
/// it is not known, and the one that read it is named as that.
#[test]
fn a_long_copy_whose_address_was_put_away_says_where_the_constant_was_read() {
    if !lldb_runs() { util::announce("SKIPPED a_long_copy_whose_address_was_put_away_says_where_the_constant_was_read: lldb did not run. This gate did NOT run."); return; }
    let (op, text) = tcpchase("blockvec");
    let origin = &op["origin"];
    assert_eq!(origin["copies"].as_array().unwrap().last().unwrap()["line"].as_u64(), Some(tcpchase_line("// BLOCKVEC")), "{text}");
    assert_eq!(origin["last_write"]["found"], false, "{text}");
    assert_eq!(steps_of(&op), ["constant 9"], "{text}");
    assert_eq!(origin["steps"][0]["read_in"], "_platform_memmove", "{text}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   9 is in a block of constants, read in _platform_memmove")), "{text}");
    for key in ["stopped", "stopped_at"] { assert!(origin.get(key).is_none(), "{key}: {origin}"); }
}

/// `origin.steps` of an operand in words: each step's kind and value, and what it was computed from when that is one value.
fn steps_of(op: &serde_json::Value) -> Vec<String> {
    op["origin"]["steps"].as_array().into_iter().flatten().map(|s| {
        let mut said = format!("{} {}", s["kind"].as_str().unwrap(), s["value"].as_str().unwrap());
        if let Some([from]) = s["inputs"].as_array().map(Vec::as_slice) { said += &format!(" from {}{}", from["value"].as_str().unwrap(), if from["expected"] == true { ", expected" } else { "" }); }
        said
    }).collect()
}

/// A lone character is a digit of the number that was written as text there. The byte after the number is a digit too in the second, and is none of its; and in
/// the first the assert expected the character `3`, 51, which the 51 that the number was made of is not.
#[test]
fn a_lone_digit_is_one_of_the_number_that_was_written() {
    if !lldb_runs() { util::announce("SKIPPED a_lone_digit_is_one_of_the_number_that_was_written: lldb did not run. This gate did NOT run."); return; }
    let (op, text) = tcpchase("digitsum");
    assert_eq!(steps_of(&op), ["formatted 107", "computed 107 from 51"], "{text}");
    assert_eq!(op["origin"]["steps"][1]["lines"][0]["line"].as_u64(), Some(tcpchase_line("// DIGITSUM")), "{text}");
    let (op, text) = tcpchase("digitpad");
    assert_eq!(steps_of(&op), ["formatted 107", "constant 107"], "{text}");
}

/// The program writes 107 as text with a table of its own, and nothing copies the text in one piece, so the number is in no block that says where it ends: it is
/// in the text itself, whether the character was read there, or was read one byte at a time from a pipe that the text was written to. In the last mode `strcpy`
/// copied the text, which has no length among its arguments.
#[test]
fn a_lone_digit_is_one_of_the_number_in_the_text_it_was_written_in() {
    if !lldb_runs() { util::announce("SKIPPED a_lone_digit_is_one_of_the_number_in_the_text_it_was_written_in: lldb did not run. This gate did NOT run."); return; }
    for mode in ["digitown", "digitsent", "digitsentcopy", "digitcopied"] {
        let (op, text) = tcpchase(mode);
        assert_eq!(steps_of(&op), ["formatted 107", "constant 107"], "{mode}:\n{text}");
        assert_eq!(op["origin"]["steps"][0]["lines"][0]["line"].as_u64(), Some(tcpchase_line("// DIGITOWN")), "{mode}:\n{text}");
    }
}

/// A float that integer instructions put together leaves them in a floating-point register, where no step of theirs made it: the last to compute is named, and
/// not the store of what the function gave.
#[test]
fn a_float_made_of_two_is_computed_where_they_were_put_together() {
    if !lldb_runs() { util::announce("SKIPPED a_float_made_of_two_is_computed_where_they_were_put_together: lldb did not run. This gate did NOT run."); return; }
    let (op, text) = tcpchase("sign");
    assert_eq!(steps_of(&op), ["computed -2.25"], "{text}");
    let step = &op["origin"]["steps"][0];
    // All of the one but its sign, and the sign of the other: each input is the part that was used, beside the number that it is a part of.
    let inputs: Vec<_> = step["inputs"].as_array().unwrap().iter().map(|i| (i["value"].as_str().unwrap(), i["of"]["value"].as_str(), i["bits"].to_string())).collect();
    // The number that the sign is of is not given.
    assert_eq!(inputs, [("4612248968380809216", Some("2.25"), "[0,62]".to_string()), ("1", None, "[63,63]".to_string())], "{step}");
    let line = tcpchase_line("// SIGNED");
    assert_eq!(step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect::<Vec<_>>(), [line], "{step}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   -2.25 was computed from 2 values at ") && l.ends_with(&format!("tcpchase.rs:{line}:"))), "{text}");
}

/// A byte of a file that was read into the program's data, and found there by an index: the read is the answer, and it is no table of the program's.
#[test]
fn a_byte_that_was_read_into_the_programs_data_is_no_table_entry() {
    if !lldb_runs() { util::announce("SKIPPED a_byte_that_was_read_into_the_programs_data_is_no_table_entry: lldb did not run. This gate did NOT run."); return; }
    let (op, text) = tcpchase("inbox");
    assert!(steps_of(&op).is_empty(), "{text}");
    assert_eq!(op["origin"]["last_write"]["syscall"]["name"], "read", "{text}");
}

/// What no instruction computed is not said to be computed: a byte of a constant, a float that is one, and what a mask left as it was, a float, an entry of a
/// table of them, and a character that was held in four bytes.
#[test]
fn a_value_that_nothing_computed_is_what_it_was_read_from() {
    if !lldb_runs() { util::announce("SKIPPED a_value_that_nothing_computed_is_what_it_was_read_from: lldb did not run. This gate did NOT run."); return; }
    let explained = |mode: &str, step: &str, said: &str| {
        let (op, text) = tcpchase(mode);
        assert_eq!(steps_of(&op), [step], "{mode}:\n{text}");
        // `said` ends with a marker after `@` where the sentence names the line that wrote the constant.
        let (said, line) = said.split_once('@').map_or((said, None), |(said, marker)| (said, Some(format!("tcpchase.rs:{}", tcpchase_line(marker)))));
        let start = format!("retrace:   {said}");
        let has = |l: &str| line.as_ref().map_or(l == start, |line| l.starts_with(&format!("{start} at ")) && l.ends_with(line));
        assert!(text.lines().any(has), "{mode}: {said} {line:?}\n{text}");
        op["origin"]["last_write"].clone()
    };
    // The code has 263, which could be a 7 and a 1 beside each other just as well, so it is not said.
    explained("part", "constant 7", "7 may be the low byte of a longer value, a constant in the code of tcpchase::part@// PART");
    explained("rate", "constant 7.25", "7.25 is a constant in the code of tcpchase::rate");
    explained("rates", "table 7.25", "7.25 was read from a table in the code of tcpchase::rate_of");
    let written = explained("positive", "constant 2.25", "2.25 is a constant in the code of tcpchase::main");
    assert_eq!(written["line"].as_u64(), Some(tcpchase_line("// POSITIVEOF")), "{written}");
    let written = explained("wide", "constant 'X'", "'X' is a constant in the code of tcpchase::main@// WIDE");
    assert_eq!((written["line"].as_u64(), written["value_after"].as_str()), (Some(tcpchase_line("// WIDE")), Some("58")), "the one byte that is followed: {written}");
}

/// Two fields are set from constants on two lines. The debug info gives the instruction that makes the second constant the line of the first field's store,
/// which the constant never passed through: the line named is the one of the store, and no line of the output has the first field's.
#[test]
fn a_constant_never_gets_its_neighbours_line() {
    if !lldb_runs() { util::announce("SKIPPED a_constant_never_gets_its_neighbours_line: lldb did not run. This gate did NOT run."); return; }
    let (op, out) = tcpchase("fields");
    let text: Vec<&str> = out.lines().collect();
    let line = tcpchase_line;
    let lw = &op["last_write"];
    assert_eq!((lw["function"].as_str(), lw["line"].as_u64()), (Some("tcpchase::choose"), Some(line("// PICKED"))), "{op}");
    assert!(text.iter().any(|l| l.starts_with("retrace:   last write: tcpchase::choose at ") && l.contains(&format!("tcpchase.rs:{} ", line("// PICKED")))), "{out}");
    assert!(!out.contains(&format!("tcpchase.rs:{}", line("// FLAG"))), "the first field's line:\n{out}");
    assert!(!out.contains("computed at"), "{out}");
    assert_eq!(lw["computed"], serde_json::json!({"file": null, "line": null}), "{op}");
    let [step] = op["origin"]["steps"].as_array().unwrap().as_slice() else { panic!("one step: {op}") };
    assert_eq!((step["kind"].as_str(), step["function"].as_str(), &step["lines"]), (Some("constant"), Some("tcpchase::choose"), &serde_json::json!([])), "{op}");
    assert!(text.contains(&"retrace:   201 is a constant in the code of tcpchase::choose"), "{out}");
}

/// The optimised build of `s.w2 = c; s.w3 = a + b;` writes both fields with one `stp` that has the first statement's line. `explain` of the
/// assert on the second names that line, which is not the one that wrote it, and says after the value that it may be the neighbour's. The
/// build that is not optimised names the second statement and says nothing of the kind.
#[test]
fn explain_says_a_store_of_two_fields_may_have_its_neighbours_line() {
    if !lldb_runs() { util::announce("SKIPPED explain_says_a_store_of_two_fields_may_have_its_neighbours_line: lldb did not run. This gate did NOT run."); return; }
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/sharedline.rs")).unwrap();
    let line_of = |marker: &str| 1 + src.lines().position(|l| l.ends_with(marker)).unwrap_or_else(|| panic!("{marker} not in sharedline.rs"));
    for (program, optimised) in [(retrace_guest::SHAREDLINE_O, true), (retrace_guest::SHAREDLINE, false)] {
        let (rec, trace) = util::record_dynamic(program);
        assert_eq!(rec.code, 101, "record: {}", rec.stderr);
        let (code, js, err) = debug(trace.to_str().unwrap(), &["--json", "--script", "explain"]);
        assert_eq!(code, 0, "{err}");
        let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
        let lines: Vec<&str> = o["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
        let text = lines.join("\n");
        let at = lines.iter().position(|l| l.starts_with("retrace:   last write: ")).unwrap_or_else(|| panic!("no last write:\n{text}"));
        let want = format!("sharedline.rs:{}", line_of(if optimised { "// FIRST" } else { "// SECOND" }));
        assert!(lines[at].contains(&want), "{want}:\n{text}");
        assert_eq!(lines[at + 1], "retrace:     value after: 5 (before: 0)", "{text}");
        let lw = &o["panics"][0]["operand"]["last_write"];
        if optimised {
            let w2 = lw["store"]["address"].as_str().unwrap_or_else(|| panic!("no store: {o}"));
            assert_eq!(lw["store"]["size"], 8, "{o}");
            assert_eq!(lw["line_shared"], true, "{o}");
            assert_eq!(lines[at + 2], format!("retrace:     one instruction wrote this and what is beside it (8 bytes at {w2}), so the line may be the neighbour's"), "{text}");
            assert_eq!(text.matches("beside it").count(), 1, "{text}");
        } else {
            assert!(lw.get("store").is_none() && lw.get("line_shared").is_none(), "{o}");
            assert!(!text.contains("beside it"), "{text}");
        }
        let _ = std::fs::remove_file(&trace);
    }
}

/// `explain` of `SHAREDLINE_O <mode>`: its JSON, its text, and the recording.
fn sharedline(mode: &str) -> (serde_json::Value, Vec<String>, std::path::PathBuf) {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::SHAREDLINE_O, &[mode]);
    assert_eq!(rec.code, 101, "record: {}", rec.stderr);
    let (code, js, err) = debug(trace.to_str().unwrap(), &["--json", "--script", "explain"]);
    assert_eq!(code, 0, "{err}");
    let o: serde_json::Value = serde_json::from_str(js.lines().next().unwrap()).unwrap();
    let text = o["output"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
    (o, text, trace)
}

/// Whether a last write of the JSON says that its line may be a neighbour's: both fields, or neither.
fn says_shared(lw: &serde_json::Value) -> bool {
    assert!(lw.is_object(), "no last write: {lw}");
    assert_eq!(lw.get("store").is_some(), lw.get("line_shared").is_some(), "{lw}");
    lw.get("store").is_some()
}

/// A temporary of the assert's own is stored beside the other side's, by one instruction, and `explain` names no last write for it: its JSON says nothing
/// of a neighbour either. `last-write` on the same bytes does name that store, and says so, in the text and in the JSON.
#[test]
fn explain_says_nothing_of_a_neighbour_in_the_json_of_a_temporary() {
    if !lldb_runs() { util::announce("SKIPPED explain_says_nothing_of_a_neighbour_in_the_json_of_a_temporary: lldb did not run. This gate did NOT run."); return; }
    let (o, text, trace) = sharedline("temporary");
    let (op, all) = (&o["panics"][0]["operand"], text.join("\n"));
    assert_eq!(op["temporary"], true, "{op}\n{all}");
    assert!(!all.contains("beside it") && !all.contains("retrace:   last write: "), "{all}");
    assert!(!says_shared(&op["last_write"]), "no line is printed for the temporary: {op}\n{all}");
    assert!(!says_shared(&op["origin"]["last_write"]), "no line is printed for the temporary: {op}\n{all}");
    let at = &o["panics"][0]["position"];
    let script = format!("goto {} {}; last-write {} 4", at[0], at[1], op["address"].as_str().unwrap());
    let (code, js, err) = debug(trace.to_str().unwrap(), &["--json", "--script", &script]);
    assert_eq!(code, 0, "{err}");
    let lw: serde_json::Value = serde_json::from_str(js.lines().last().unwrap()).unwrap();
    assert!(says_shared(&lw), "the store is a wide one: {lw}");
    let _ = std::fs::remove_file(&trace);
}

/// The operand is a field of a copy made sixteen bytes at once: `explain` names that store as a copy, with no word of a neighbour, and its JSON has none.
/// Behind the copy is the `stp` of the two fields, which is the last write it names, with the line and the fields.
#[test]
fn explain_says_nothing_of_a_neighbour_in_the_json_of_a_copy() {
    if !lldb_runs() { util::announce("SKIPPED explain_says_nothing_of_a_neighbour_in_the_json_of_a_copy: lldb did not run. This gate did NOT run."); return; }
    let (o, text, trace) = sharedline("copied");
    let _ = std::fs::remove_file(&trace);
    let (op, all) = (&o["panics"][0]["operand"], text.join("\n"));
    assert!(text.iter().any(|l| l.starts_with("retrace:   copied by sharedline::keep ")), "{all}");
    assert_eq!(op["last_write"]["function"], "sharedline::keep", "{op}\n{all}");
    assert!(!says_shared(&op["last_write"]), "no line is printed for the copy: {op}\n{all}");
    assert_eq!(op["origin"]["last_write"]["function"], "sharedline::fill", "{op}\n{all}");
    assert!(says_shared(&op["origin"]["last_write"]), "{op}\n{all}");
    assert_eq!(text.iter().filter(|l| l.contains("beside it")).count(), 1, "{all}");
}
