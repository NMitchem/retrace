//! The README's second example, run the way the README shows it. `examples/orders` is a small HTTP server and its test.
//! The server counts an ordered item into the reply's status, so the test reads 201 where it expected 200. Checked here:
//!
//! - a plain `cargo test` fails with `left: 201` and `right: 200` and nothing about the server;
//! - the README's command, read from the README, prints every `retrace:` line the README shows, the last of which names
//!   the server's line, the one that carries its `// one more item` comment;
//! - no server is left running;
//! - the answer is the same line when the installed `stable` toolchain builds the example, which is what a reader has: another compiler lays the same
//!   source out in other instructions. That run skips loudly where there is no such toolchain or it is the pinned one.
//!
//! The crate is copied to a scratch directory, as a reader copies the installed example. It skips loudly without cargo.
mod util;

use std::path::Path;
use util::cargo::{cargo_path, copy_fixture, remove_fixture_copy};
use util::{run_bounded, Bounded};

const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/orders/Cargo.toml");
const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md");

/// The `$` commands and the `retrace:` lines of the README's console block about the orders example.
fn readme_block() -> (Vec<String>, Vec<String>) {
    let readme = std::fs::read_to_string(README).unwrap();
    let block = readme.split("```console\n").skip(1).filter_map(|b| b.split("\n```").next())
        .find(|b| b.contains("examples/orders"))
        .expect("the README has no console block about examples/orders");
    let commands = block.lines().filter_map(|l| l.strip_prefix("$ ")).map(str::to_string).collect();
    let lines = block.lines().filter(|l| l.starts_with("retrace:")).map(str::to_string).collect();
    (commands, lines)
}

/// A `retrace:` line with what differs from run to run taken out: positions, addresses, ports, directories and the
/// names of recordings. A source line number stays.
fn normal(line: &str) -> String {
    let words: Vec<String> = line.split(' ').map(|w| {
        let w = if w.contains('/') { w.rsplit('/').next().unwrap() } else { w };
        if w.starts_with("0x") { return "0x_".into(); }
        if let Some(rest) = w.strip_prefix("127.0.0.1:") {
            return format!("127.0.0.1:_{}", rest.trim_start_matches(|c: char| c.is_ascii_digit()));
        }
        // A recording's name holds a build hash and process ids.
        if w.ends_with(".retrace") { "_.retrace".into() } else { w.to_string() }
    }).collect();
    // `(n, k)`, and the same two numbers as `goto n k` takes them.
    let mut out = words.join(" ");
    for (open, close) in [("(", ")"), ("goto ", ";")] {
        let mut from = 0;
        while let Some(at) = out[from..].find(open).map(|p| p + from + open.len()) {
            from = at;
            let Some(end) = out[at..].find(close).map(|p| p + at) else { break };
            if !out[at..end].is_empty() && out[at..end].bytes().all(|b| b.is_ascii_digit() || b == b',' || b == b' ') {
                out.replace_range(at..end, "_");
            }
        }
    }
    out
}

/// `sh -c <command>` in `dir`, with `retrace` on PATH being the binary under test and the toolchain that this test runs with.
fn shell(dir: &Path, command: &str) -> Bounded { shell_with(dir, command, std::env::var("RUSTUP_TOOLCHAIN").ok().as_deref()) }

/// The same with this toolchain.
fn shell_with(dir: &Path, command: &str, toolchain: Option<&str>) -> Bounded {
    let bin = dir.parent().unwrap().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let link = bin.join("retrace");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(util::bin(), &link).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut env: Vec<(String, String)> = vec![("PATH".into(), path)];
    for k in ["HOME", "CARGO_HOME", "RUSTUP_HOME", "TMPDIR"] {
        if let Ok(v) = std::env::var(k) { env.push((k.into(), v)); }
    }
    if let Some(t) = toolchain { env.push(("RUSTUP_TOOLCHAIN".into(), t.into())); }
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    run_bounded("/bin/sh", &["-c", &format!("cd '{}' && {command}", dir.display())], &env, 600)
}

/// No process runs a binary from under `dir`.
fn assert_no_server(dir: &Path) {
    let ps = std::process::Command::new("ps").args(["-axo", "command="]).output().expect("ps");
    let at = dir.file_name().unwrap().to_str().unwrap();
    let scratch = dir.parent().unwrap().file_name().unwrap().to_str().unwrap();
    let left: Vec<String> = String::from_utf8_lossy(&ps.stdout).lines()
        .filter(|l| l.contains(&format!("{scratch}/{at}/target/"))).map(str::to_string).collect();
    assert!(left.is_empty(), "left running: {left:?}");
}

/// The README's command that records.
fn cargo_test(commands: &[String]) -> &String {
    commands.iter().find(|c| c.contains("cargo test")).unwrap_or_else(|| panic!("no cargo test in {commands:?}"))
}

/// The end of the line that names the server's line, `normal`.
fn answer(dir: &Path) -> String {
    let source = std::fs::read_to_string(dir.join("src/main.rs")).unwrap();
    let line = 1 + source.lines().position(|l| l.contains("// one more item")).expect("the marker comment");
    format!("201 was computed from 200, the value the assert expected, at main.rs:{line}")
}

#[test]
fn the_readme_demo_names_the_servers_line() {
    if cargo_path().is_none() {
        util::announce("SKIPPED the_readme_demo_names_the_servers_line: cargo is not runnable. This gate did NOT run.");
        return;
    }
    let (commands, shown) = readme_block();
    assert!(commands.iter().any(|c| c.contains("share/retrace/examples/orders")), "the README copies the installed example: {commands:?}");
    let command = cargo_test(&commands);

    let dir = copy_fixture(MANIFEST, "orders");
    let answer = answer(&dir);
    assert!(shown.iter().any(|l| normal(l).ends_with(&answer)), "the README shows `{answer}`: {shown:#?}");

    let plain = shell(&dir, "cargo test");
    let out = format!("{}{}", String::from_utf8_lossy(&plain.stdout), plain.stderr);
    assert_eq!(plain.code, Some(101), "{out}");
    assert!(out.contains("left: 201\n") && out.contains("right: 200\n"), "{out}");
    assert!(!out.contains("retrace:") && !out.contains("main.rs:"), "a plain run says nothing about the server:\n{out}");
    assert_no_server(&dir);

    let run = shell(&dir, command);
    let out = format!("{}{}", String::from_utf8_lossy(&run.stdout), run.stderr);
    assert_eq!(run.code, Some(101), "{out}");
    let printed: Vec<String> = out.lines().filter(|l| l.starts_with("retrace:")).map(normal).collect();
    let mut rest = printed.iter();
    for want in &shown {
        let want_normal = normal(want);
        assert!(rest.any(|l| *l == want_normal), "the README shows, in this order, a line that is not printed:\n  {want}\n{out}");
    }
    assert!(printed.iter().any(|l| l.ends_with(&answer)), "{out}");
    assert_no_server(&dir);
    remove_fixture_copy(&dir);
}

/// What `rustc --version` says with this toolchain, or with the one this test runs with. `None` where it does not run.
fn rustc_version(toolchain: Option<&str>) -> Option<String> {
    let mut rustc = std::process::Command::new("rustc");
    if let Some(t) = toolchain { rustc.env("RUSTUP_TOOLCHAIN", t); }
    let out = rustc.arg("--version").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The installed `stable` toolchain's version, or why there is no second run with it.
fn another_stable() -> Result<String, String> {
    let list = std::process::Command::new("rustup").args(["toolchain", "list"]).output().map_err(|e| format!("rustup did not run ({e})"))?;
    if !String::from_utf8_lossy(&list.stdout).lines().any(|l| l.starts_with("stable")) { return Err("rustup has no stable toolchain".into()); }
    let stable = rustc_version(Some("stable")).ok_or("the stable toolchain's rustc did not run")?;
    if rustc_version(None).as_ref() == Some(&stable) { return Err(format!("the stable toolchain is the one the other test uses, {stable}")); }
    Ok(stable)
}

#[test]
fn the_demo_names_the_servers_line_when_the_stable_toolchain_builds_it() {
    let stable = match cargo_path().ok_or("cargo is not runnable".to_string()).and_then(|_| another_stable()) {
        Ok(version) => version,
        Err(why) => {
            util::announce(&format!("SKIPPED the_demo_names_the_servers_line_when_the_stable_toolchain_builds_it: {why}. This gate did NOT run."));
            return;
        }
    };
    let (commands, _) = readme_block();
    let dir = copy_fixture(MANIFEST, "orders-stable");
    let run = shell_with(&dir, cargo_test(&commands), Some("stable"));
    let out = format!("{}{}", String::from_utf8_lossy(&run.stdout), run.stderr);
    assert_eq!(run.code, Some(101), "{stable}:\n{out}");
    let printed: Vec<String> = out.lines().filter(|l| l.starts_with("retrace:")).map(normal).collect();
    let (written, answer) = ("retrace:   201 was written as text in ", answer(&dir));
    let at = |said: &dyn Fn(&String) -> bool| printed.iter().position(said);
    let (written, answer) = (at(&|l| l.starts_with(written)), at(&|l| l.ends_with(&answer)));
    assert!(written.is_some() && written < answer, "{stable}: the number was written as text, and the server's line made it:\n{out}");
    assert_no_server(&dir);
    remove_fixture_copy(&dir);
}
