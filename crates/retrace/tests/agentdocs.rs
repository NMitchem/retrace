//! The agent-facing docs are read as source. Every command they show exists, the skill's frontmatter is
//! valid, the paste-in snippet is the guide's, and the plugin manifests agree.

use std::fs;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

/// The text inside code spans and fenced blocks. A block fenced as `markdown` (the guide's copy of the snippet) is
/// Markdown text, so only its code spans count, as in the snippet's own file.
fn code_text(md: &str) -> String {
    let mut out = String::new();
    let mut fenced = false;
    let mut prose = false;
    for line in md.lines() {
        if let Some(info) = line.trim_start().strip_prefix("```") {
            fenced = !fenced;
            prose = fenced && matches!(info.trim(), "markdown" | "md");
            continue;
        }
        if fenced && !prose {
            out.push_str(line);
            out.push('\n');
        } else {
            for (i, part) in line.split('`').enumerate() {
                if i % 2 == 1 {
                    out.push_str(part);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Every `"word"` that begins a match arm (`"word" =>`, or `Some("word")` when `arrow` is false).
fn quoted_arms(src: &str, arrow: bool) -> Vec<String> {
    let mut v = Vec::new();
    for line in src.lines() {
        let t = line.trim_start();
        let mut rest = if arrow {
            t
        } else {
            match t.strip_prefix("Some(") {
                Some(r) => r,
                None => continue,
            }
        };
        while let Some(r) = rest.strip_prefix('"') {
            let Some(end) = r.find('"') else { break };
            v.push(r[..end].to_string());
            rest = r[end + 1..].trim_start();
            rest = rest.strip_prefix('|').map(str::trim_start).unwrap_or(rest);
        }
    }
    v
}

fn subcommands() -> Vec<String> {
    let main = read("crates/retrace/src/main.rs");
    let start = main.find("fn run(a: &[String]) -> i32").expect("run()");
    let body = &main[start..];
    let end = body.find("\n}\n").expect("end of run()");
    quoted_arms(&body[..end], false)
}

fn debugger_verbs() -> Vec<String> {
    let dbg = read("crates/retrace/src/debug.rs");
    let start = dbg.find("fn parse_one(").expect("parse_one");
    let body = &dbg[start..];
    let end = body.find("\n}\n").expect("end of parse_one");
    quoted_arms(&body[..end], true)
}

const DOCS: [&str; 4] = ["README.md", "docs/guide.md", "plugin/skills/retrace/SKILL.md", "docs/agents-snippet.md"];

#[test]
fn every_command_the_docs_show_exists() {
    let subs = subcommands();
    let verbs = debugger_verbs();
    assert!(subs.contains(&"record".to_string()) && subs.contains(&"lldb".to_string()), "{subs:?}");
    assert!(verbs.contains(&"reverse-continue".to_string()), "{verbs:?}");
    for doc in DOCS {
        let code = code_text(&read(doc));
        let mut i = 0;
        while let Some(p) = code[i..].find("retrace ") {
            let at = i + p;
            i = at + 8;
            // Only the command name itself, not a path such as `target/retrace record` or a word
            // ending in "retrace".
            if at > 0 && !code[..at].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '(') {
                continue;
            }
            let word: String = code[i..].chars().take_while(|c| c.is_ascii_lowercase() || *c == '-').collect();
            if word.is_empty() || word.starts_with('-') {
                continue;
            }
            let after = code[i + word.len()..].chars().next();
            if after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
                continue;
            }
            assert!(subs.contains(&word), "{doc}: `retrace {word}` is not a subcommand ({subs:?})");
        }
        let mut j = 0;
        while let Some(p) = code[j..].find("--script '") {
            let s = j + p + 10;
            let e = code[s..].find('\'').unwrap_or_else(|| panic!("{doc}: unterminated --script")) + s;
            for seg in code[s..e].split(';') {
                let Some(verb) = seg.split_whitespace().next() else { continue };
                if verb.starts_with('<') {
                    continue; // a placeholder such as '<commands>'
                }
                assert!(verbs.contains(&verb.to_string()), "{doc}: `{verb}` is not a debugger command ({verbs:?})");
            }
            j = e;
        }
    }
}

#[test]
fn skill_frontmatter_is_valid() {
    let s = read("plugin/skills/retrace/SKILL.md");
    assert!(s.starts_with("---\n"), "frontmatter must open the file");
    let end = s[4..].find("\n---").expect("frontmatter must close") + 4;
    let fm = &s[4..end];
    assert!(fm.lines().any(|l| l.trim() == "name: retrace"), "name: retrace");
    let d = fm.lines().find_map(|l| l.strip_prefix("description:")).expect("description").trim();
    let d = d.trim_matches('"');
    assert!(d.chars().count() < 1536, "description is {} chars", d.chars().count());
    let first = d.split(". ").next().unwrap();
    assert!(first.contains("Use when"), "the first sentence must carry the trigger: {first}");
    // 275: room for the ambient section without cutting guidance agents use.
    assert!(s.lines().count() < 275, "SKILL.md stays under 275 lines");
}

#[test]
fn snippet_matches_guide() {
    let snippet = read("docs/agents-snippet.md");
    let body = snippet.trim();
    assert!(!body.is_empty() && body.lines().count() <= 6, "the snippet is 3 to 6 lines");
    assert!(read("docs/guide.md").contains(body), "docs/guide.md must embed docs/agents-snippet.md verbatim");
}

#[test]
fn plugin_manifests_agree() {
    let m: serde_json::Value = serde_json::from_str(&read(".claude-plugin/marketplace.json")).expect("marketplace.json");
    let p: serde_json::Value = serde_json::from_str(&read("plugin/.claude-plugin/plugin.json")).expect("plugin.json");
    assert_eq!(m["name"], "retrace");
    assert_eq!(p["name"], "retrace");
    assert_eq!(m["plugins"][0]["name"], p["name"]);
    assert_eq!(m["plugins"][0]["source"], "./plugin");
    assert_eq!(p["author"]["name"], "Noah Mitchem");
}

const CONTEXT_LINE: &str = "retrace is recording cargo test runs: a failing test prints retrace: lines naming the line that wrote the bad value; RETRACE_AMBIENT=0 turns it off.";
const EXPORT_LINE: &str = "export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER=\"retrace test\"";

#[test]
fn ambient_hook_is_registered() {
    use std::os::unix::fs::PermissionsExt;
    let h: serde_json::Value = serde_json::from_str(&read("plugin/hooks/hooks.json")).expect("hooks.json");
    let entries = h["hooks"]["SessionStart"].as_array().expect("SessionStart entries");
    let mut matchers = Vec::new();
    for e in entries {
        matchers.push(e["matcher"].as_str().expect("matcher").to_string());
        let cmd = &e["hooks"][0];
        assert_eq!(cmd["type"], "command");
        assert!(cmd["command"].as_str().unwrap().contains("hooks/ambient.sh"), "{cmd}");
    }
    for m in ["startup", "resume", "clear", "compact"] {
        assert!(matchers.iter().any(|x| x.split('|').any(|y| y == m)), "no SessionStart matcher {m}: {matchers:?}");
    }
    let mode = fs::metadata(root().join("plugin/hooks/ambient.sh")).expect("ambient.sh").permissions().mode();
    assert!(mode & 0o111 != 0, "ambient.sh must be executable");
}

/// Runs `ambient.sh` (or a copy with `DEFAULT_ON=0` when `default_on` is false) with a fake `retrace` whose
/// `test --check` exits `check_status`. `env` is added to a bare environment. Returns the env file's text and
/// the script's stdout, and asserts exit 0.
fn run_hook_with(tag: &str, default_on: bool, check_status: i32, env: &[(&str, &str)]) -> (String, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("retrace-hook-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("retrace");
    fs::write(&fake, format!("#!/bin/sh\n[ \"$1 $2\" = \"test --check\" ] && exit {check_status}\nexit 2\n")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let envfile = dir.join("env");
    fs::write(&envfile, "").unwrap();
    let shipped = read("plugin/hooks/ambient.sh");
    let script = dir.join("ambient.sh");
    fs::write(&script, if default_on { shipped } else { shipped.replace("DEFAULT_ON=1\n", "DEFAULT_ON=0\n") }).unwrap();
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(&script)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("CLAUDE_ENV_FILE", &envfile);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run ambient.sh");
    assert!(out.status.success(), "ambient.sh must exit 0: {out:?}");
    let written = fs::read_to_string(&envfile).unwrap();
    let _ = fs::remove_dir_all(&dir);
    (written, String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_hook(tag: &str, check_status: i32, env: &[(&str, &str)]) -> (String, String) {
    run_hook_with(tag, true, check_status, env)
}

fn assert_on(tag: &str, (file, stdout): (String, String)) {
    assert_eq!(file.matches(EXPORT_LINE).count(), 1, "{tag}: {file:?}");
    assert_eq!(file.lines().count(), 1, "{tag}: {file:?}");
    assert_eq!(stdout.trim_end(), CONTEXT_LINE, "{tag}");
}

fn assert_silent(tag: &str, (file, stdout): (String, String)) {
    assert!(file.is_empty(), "{tag}: wrote {file:?}");
    assert!(stdout.is_empty(), "{tag}: printed {stdout:?}");
}

#[test]
fn ambient_hook_default_is_on() {
    let shipped = read("plugin/hooks/ambient.sh");
    assert_eq!(shipped.lines().filter(|l| *l == "DEFAULT_ON=1").count(), 1, "exactly one DEFAULT_ON=1 line");
    assert_on("unset", run_hook("default", 0, &[]));
    assert_on("explicit 1", run_hook("on", 0, &[("RETRACE_AMBIENT", "1")]));
}

#[test]
fn ambient_hook_respects_off_and_existing() {
    assert_silent("off", run_hook("off", 0, &[("RETRACE_AMBIENT", "0")]));
    assert_silent(
        "existing",
        run_hook("existing", 0, &[("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER", "retrace record")]),
    );
    assert_silent("nocheck", run_hook("nocheck", 1, &[]));
}

#[test]
fn ambient_hook_opt_in_variant() {
    assert_silent("opt-in unset", run_hook_with("optin-unset", false, 0, &[]));
    assert_silent("opt-in off", run_hook_with("optin-off", false, 0, &[("RETRACE_AMBIENT", "0")]));
    assert_on("opt-in on", run_hook_with("optin-on", false, 0, &[("RETRACE_AMBIENT", "1")]));
}
