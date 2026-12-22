//! `--format json`, `cheby check --fix` and `cheby test
//! --report-failures-only` end to end (D-1944, D-1945, D-1946).
//!
//! With `--format json`, diagnostics and tool errors are JSON lines on
//! standard error and test results JSON lines on standard output. `--fix`
//! applies the helps that are marked as sure fixes, checks again, and leaves
//! guesses and helps that silence a warning alone.
//!
//! Every package gets a fresh `CHEBY_CACHE` of its own (D-1128).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};
use serde_json::Value;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// A package `app` in a fresh directory, with `main` as its root module.
struct Package {
    dir: FreshDir,
    cache: FreshDir,
}

impl Package {
    fn new(main: &str) -> Self {
        let package = Self {
            dir: FreshDir::create("cli-format").unwrap(),
            cache: FreshDir::create("cli-format-cache").unwrap(),
        };
        std::fs::create_dir_all(package.root().join("src")).unwrap();
        std::fs::write(
            package.root().join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(package.main(), main).unwrap();
        package
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn main(&self) -> PathBuf {
        self.root().join("src/main.cheby")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.main()).unwrap()
    }

    fn cheby(&self, args: &[&str]) -> RunOutput {
        cheby_in(self.root(), self.cache.path(), args)
    }
}

fn cheby_in(dir: &Path, cache: &Path, args: &[&str]) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    cmd.arg("--color=never")
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env(CACHE_ENV, cache)
        .env_remove("CHEBY_DUMP_DIR")
        .env_remove("CHEBY_PHASES");
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// Every line of `text` as a JSON object.
fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| {
            let value = serde_json::from_str::<Value>(line);
            assert!(value.as_ref().is_ok_and(Value::is_object), "{line}");
            value.unwrap()
        })
        .collect()
}

/// Habits of other languages with sure fixes: a type word, a `;`, `var`,
/// single quotes and `->` in an arm, which are grammar errors, and `true`,
/// which only name resolution finds once they are gone (D-452). The unused
/// binding has a help that would only silence it.
const HABITS: &str = "//! Habits.

import std::io

pub fn double(x: int) -> Int {
  x * 2;
}

fn main() -> Nil {
  var flag = true
  let name = 'world'
  let unused = 1
  case flag {
    True -> io::println(\"hello {name}\")
    False => io::println(\"{double(2)}\")
  }
}
";

const FIXED: &str = "//! Habits.

import std::io

pub fn double(x: Int) -> Int {
  x * 2
}

fn main() -> Nil {
  let flag = True
  let name = \"world\"
  let unused = 1
  case flag {
    True => io::println(\"hello {name}\")
    False => io::println(\"{double(2)}\")
  }
}
";

/// Each diagnostic is one JSON object on standard error with the parts of
/// the text form, and nothing is written to standard output.
// @decisions: D-1944
#[test]
fn diagnostics_are_json_lines_on_standard_error() {
    let package = Package::new(HABITS);
    let out = package.cheby(&["check", "--format", "json"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    let found = lines(&out.stderr);
    assert!(found.iter().all(|d| d["type"] == "diagnostic"));
    assert!(found.iter().all(|d| d["severity"] == "error"));
    let codes: Vec<&str> = found.iter().map(|d| d["code"].as_str().unwrap()).collect();
    assert_eq!(
        codes,
        ["E0013", "E0003", "E0013", "E0003", "E0013", "E0012"]
    );
    // `int` at 5:18, bytes 46 to 49, with the edit of its help.
    let int = &found[0];
    assert_eq!(int["message"], "expected a type, found identifier");
    assert_eq!(int["file"], "src/main.cheby");
    assert_eq!(
        (
            &int["line"],
            &int["column"],
            &int["end_line"],
            &int["end_column"]
        ),
        (
            &Value::from(5),
            &Value::from(18),
            &Value::from(5),
            &Value::from(21)
        )
    );
    assert_eq!(
        (&int["start"], &int["end"]),
        (&Value::from(46), &Value::from(49))
    );
    assert_eq!(int["labels"][0]["primary"], true);
    let help = &int["helps"][0];
    assert_eq!(
        help["message"],
        "type names start with an upper-case letter; write `Int`"
    );
    assert_eq!(help["fix"], true);
    assert_eq!(help["edits"][0]["replacement"], "Int");
    assert_eq!(
        (&help["edits"][0]["start"], &help["edits"][0]["end"]),
        (&Value::from(46), &Value::from(49))
    );
    // The quotes' fix has two edits, and E0012's help has none.
    assert_eq!(found[3]["helps"][0]["edits"].as_array().unwrap().len(), 2);
    assert_eq!(found[5]["helps"][0]["fix"], false);
    assert_eq!(found[5]["helps"][0]["edits"].as_array().unwrap().len(), 0);
    // The text form is the default, and the flag is global.
    let text = package.cheby(&["check"]);
    assert!(
        text.stderr.starts_with("error[E0013]: expected a type"),
        "{}",
        text.stderr
    );
    let before = package.cheby(&["--format=json", "check"]);
    assert_eq!(before.stderr, out.stderr);
}

/// `--fix` applies the sure fixes, checks again and applies those the
/// first round uncovered (D-452). What is left is reported as always.
#[test]
fn fix_applies_sure_fixes_round_after_round() {
    let package = Package::new(HABITS);
    let out = package.cheby(&["check", "--fix"]);
    // E0012 has no fix, so the later phases never ran: `true` stays.
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let fixed: Vec<&str> = out
        .stderr
        .lines()
        .filter(|line| line.starts_with("fixed: "))
        .collect();
    assert_eq!(
        fixed,
        [
            "fixed: src/main.cheby:5:18: type names start with an upper-case letter; write `Int`",
            "fixed: src/main.cheby:6:8: statements are separated by line breaks, not `;`",
            "fixed: src/main.cheby:10:3: Cheby has no `var`; write `let`",
            "fixed: src/main.cheby:11:14: strings use double quotes, such as \"text\"",
            "fixed: src/main.cheby:14:10: a `case` arm uses `=>`; write `=>`",
        ]
    );
    assert!(
        out.stderr
            .contains("error[E0012]: unexpected `(` in string interpolation")
    );
    assert_eq!(
        package.text(),
        FIXED.replace("let flag = True", "let flag = true")
    );
}

/// Once the grammar errors are gone, one call fixes `true`, and the help
/// that would only silence the unused binding is not applied.
#[test]
#[cfg_attr(
    windows,
    ignore = "a check that passes evaluates constants with the JIT (D-545)"
)]
fn fix_reaches_the_later_phases_and_leaves_other_helps() {
    let source = HABITS.replace("\"{double(2)}\"", "\"no\"");
    let package = Package::new(&source);
    let out = package.cheby(&["check", "--fix", "--format", "json"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let found = lines(&out.stderr);
    let kinds: Vec<&str> = found.iter().map(|d| d["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["fix", "fix", "fix", "fix", "fix", "fix", "diagnostic"]
    );
    let last_fix = &found[5];
    assert_eq!(last_fix["code"], "E0042");
    assert_eq!(
        (&last_fix["file"], &last_fix["line"], &last_fix["column"]),
        (
            &Value::from("src/main.cheby"),
            &Value::from(10),
            &Value::from(14)
        )
    );
    let warning = &found[6];
    assert_eq!(
        (&warning["code"], &warning["severity"]),
        (&Value::from("W0002"), &Value::from("warning"))
    );
    assert_eq!(warning["helps"][0]["fix"], false);
    assert_eq!(package.text(), FIXED.replace("\"{double(2)}\"", "\"no\""));
    // Nothing is left to fix: the file stays as it is.
    let again = package.cheby(&["check", "--fix"]);
    assert_eq!(again.status, Some(0));
    assert!(!again.stderr.contains("fixed: "), "{}", again.stderr);
    assert_eq!(package.text(), FIXED.replace("\"{double(2)}\"", "\"no\""));
    // A denied warning is an error under its own code, with the note.
    let denied = package.cheby(&["check", "--deny-warnings", "--format", "json"]);
    assert_eq!(denied.status, Some(1));
    let found = lines(&denied.stderr);
    assert_eq!(
        (&found[0]["code"], &found[0]["severity"]),
        (&Value::from("W0002"), &Value::from("error"))
    );
    assert_eq!(
        found[0]["notes"][0],
        "warnings are denied by `--deny-warnings`"
    );
}

/// A guess among names and the rename of a declaration are not sure
/// fixes: their helps have edits, for an editor to offer, and no mark, and
/// `--fix` writes nothing.
#[test]
fn fix_leaves_guesses_alone() {
    let guess = "//! A guess.

import std::io

fn main() -> Nil {
  let total = 1
  io::println(\"{totl}\")
}
";
    let rename = "//! A rename.

fn main() -> Nil {
  let myTotal = 1
  let _ = myTotal
}
";
    for (source, code) in [(guess, "E0042"), (rename, "E0006")] {
        let package = Package::new(source);
        let out = package.cheby(&["check", "--fix", "--format", "json"]);
        assert_eq!(out.status, Some(1), "{}", out.stderr);
        let found = lines(&out.stderr);
        assert!(
            found.iter().all(|d| d["type"] == "diagnostic"),
            "{}",
            out.stderr
        );
        let helps: Vec<&Value> = found
            .iter()
            .filter(|d| d["code"] == code)
            .flat_map(|d| d["helps"].as_array().unwrap())
            .filter(|help| !help["edits"].as_array().unwrap().is_empty())
            .collect();
        assert!(!helps.is_empty(), "{code}: {}", out.stderr);
        assert!(helps.iter().all(|help| help["fix"] == false), "{code}");
        assert_eq!(package.text(), source, "{code}");
    }
}

/// D-1953: W0014's fix is sure, so `check --fix` puts the imports in
/// the three blocks, comments with their imports, and leaves them as
/// `cheby fmt` would.
#[test]
fn fix_puts_the_imports_in_order() {
    let source = "//! Imports.

// Ours.
import app::util // last
import std::list
import std::io

fn main() -> Nil {
  let count = list::length([util::one()])
  io::println(\"{count}\")
}
";
    let package = Package::new(source);
    std::fs::write(
        package.root().join("src/util.cheby"),
        "//! Util.\n\npub fn one() -> Int {\n  1\n}\n",
    )
    .unwrap();
    let warned = package.cheby(&["check"]);
    assert_eq!(warned.status, Some(0), "{}", warned.stderr);
    assert!(
        warned
            .stderr
            .contains("warning[W0014]: the imports are not in order"),
        "{}",
        warned.stderr
    );
    assert_eq!(package.cheby(&["check", "--deny-warnings"]).status, Some(1));
    let out = package.cheby(&["check", "--fix"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stderr,
        "fixed: src/main.cheby:3:1: put the imports in order, as `cheby fmt` does\n"
    );
    assert_eq!(
        package.text(),
        source.replace(
            "// Ours.\nimport app::util // last\nimport std::list\nimport std::io\n",
            "import std::io\nimport std::list\n\n// Ours.\nimport app::util // last\n"
        )
    );
    assert_eq!(package.cheby(&["fmt", "--check"]).status, Some(0));
    assert_eq!(package.cheby(&["check", "--deny-warnings"]).status, Some(0));
}

/// A tool error is a JSON line too, and usage errors stay text.
#[test]
fn tool_errors_are_json_lines() {
    let dir = FreshDir::create("cli-format-empty").unwrap();
    let cache = FreshDir::create("cli-format-cache").unwrap();
    let out = cheby_in(dir.path(), cache.path(), &["check", "--format", "json"]);
    assert_eq!(out.status, Some(1));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "{\"type\":\"error\",\"message\":\"could not find `cheby.toml` in the current directory or any parent\"}\n"
    );
    let usage = cheby_in(dir.path(), cache.path(), &["check", "--format", "yaml"]);
    assert_eq!(usage.status, Some(2));
    assert!(
        usage.stderr.starts_with("error: invalid value 'yaml'"),
        "{}",
        usage.stderr
    );
}

const TESTS: &str = "//! Tests.

import std::io

fn double(x: Int) -> Int {
  x * 2
}

test \"doubles\" {
  io::println(\"from the test\")
  assert double(2) == 4
}

test \"fails\" {
  io::eprintln(\"to standard error\")
  assert double(2) == 5
}
";

/// A test's line has its captured output and its failure, and a summary
/// line ends the results, all on standard output.
// @decisions: D-1946
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn results_are_json_lines_on_standard_output() {
    let package = Package::new(TESTS);
    let out = package.cheby(&["test", "--format", "json"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(
        out.stdout,
        concat!(
            r#"{"type":"test","module":"app","name":"doubles","outcome":"passed","stdout":"from the test\n"}"#,
            "\n",
            r#"{"type":"test","module":"app","name":"fails","outcome":"failed","stderr":"to standard error\n","#,
            r#""failure":"panicked at src/main.cheby:16:10:\nassertion failed: double(2) == 5\n  left: 4\n right: 5\n"}"#,
            "\n",
            r#"{"type":"summary","passed":1,"failed":0,"filtered_out":0}"#,
            "\n"
        )
        .replace(r#""passed":1,"failed":0"#, r#""passed":1,"failed":1"#)
    );
    lines(&out.stdout);
}

/// `--report-failures-only` writes no line for a passing test and drops
/// its output, in both formats; the summary still counts it.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn failures_only_leaves_passing_tests_out() {
    let package = Package::new(TESTS);
    let text = package.cheby(&["test", "--report-failures-only"]);
    assert_eq!(text.status, Some(1));
    assert_eq!(text.stderr, "to standard error\n");
    assert_eq!(
        text.stdout,
        "test app \"fails\" ... FAILED\n\n---- app \"fails\" ----\npanicked at \
         src/main.cheby:16:10:\nassertion failed: double(2) == 5\n  left: 4\n right: 5\n\ntest \
         result: FAILED. 1 passed; 1 failed; 0 filtered out\n"
    );
    let json = package.cheby(&["test", "--report-failures-only", "--format", "json"]);
    let found = lines(&json.stdout);
    let kinds: Vec<(&str, &str)> = found
        .iter()
        .map(|d| {
            (
                d["type"].as_str().unwrap(),
                d["name"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(kinds, [("test", "fails"), ("summary", "")]);
    // With only passing tests selected, the summary is the whole output.
    let passing = package.cheby(&["test", "--report-failures-only", "doubles"]);
    assert_eq!(passing.status, Some(0));
    assert_eq!(
        passing.stdout,
        "test result: ok. 1 passed; 0 failed; 1 filtered out\n"
    );
}

/// Tests whose module warns: an unused binding.
const WARNS: &str = "//! Tests.

import std::io

fn double(x: Int) -> Int {
  let unused = 1
  x * 2
}

test \"doubles\" {
  io::eprintln(\"from the test\")
  assert double(2) == 4
}
";

/// [`WARNS`] with a record update in a test, which `--reuse-report`
/// reports.
const REPORTS: &str = "//! Tests.

import std::io

type Point { x: Int, y: Int }

fn double(x: Int) -> Int {
  let unused = 1
  x * 2
}

test \"doubles\" {
  io::eprintln(\"from the test\")
  let start = Point { x: 0, y: 0 }
  let next = Point { ..start, y: 5 }
  assert double(next.y) == 10
}
";

/// The seed in a `note: seed N` line, or `None` for another line.
fn seed_of(line: &str) -> Option<i64> {
    let digits = line.strip_prefix("seed ")?;
    digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| digits.parse().ok())
        .flatten()
}

/// `--seed random` writes `note: seed N` to standard error after the
/// warnings and the reuse report and before the first test, also when no
/// test is selected, as a `{"type":"note"}` line under `--format json`,
/// and never after a compile error; another seed writes no note (D-1807,
/// D-1980, D-1981). `--prune-failures` on a single file is a tool error
/// (D-1976).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn the_seed_note_comes_before_the_tests() {
    let package = Package::new(REPORTS);
    let text = package.cheby(&[
        "test",
        "--no-failure-file",
        "--reuse-report",
        "--seed",
        "random",
    ]);
    assert_eq!(text.status, Some(0), "{}", text.stderr);
    let written: Vec<&str> = text.stderr.lines().collect();
    let seeds: Vec<(usize, i64)> = written
        .iter()
        .enumerate()
        .filter_map(|(at, line)| Some((at, seed_of(line.strip_prefix("note: ")?)?)))
        .collect();
    let &[(note, seed)] = seeds.as_slice() else {
        panic!("not one seed note: {}", text.stderr);
    };
    assert!(seed <= 9_007_199_254_740_991, "{seed}");
    let warning = written
        .iter()
        .position(|line| line.starts_with("warning"))
        .unwrap_or_else(|| panic!("no warning: {}", text.stderr));
    assert!(warning < note, "{}", text.stderr);
    let report = written
        .iter()
        .rposition(|line| line.starts_with("reuse: "))
        .unwrap_or_else(|| panic!("no reuse report: {}", text.stderr));
    assert!(report < note, "{}", text.stderr);
    // The test's own output follows it.
    assert_eq!(
        written.get(note.saturating_add(1)..),
        Some(&["from the test"][..]),
        "{}",
        text.stderr
    );

    // With no test selected the note is still there, before the summary.
    let unselected = package.cheby(&[
        "test",
        "--no-failure-file",
        "--seed",
        "random",
        "nothing-has-this-name",
    ]);
    assert_eq!(unselected.status, Some(0), "{}", unselected.stderr);
    assert!(
        unselected
            .stderr
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("note: "))
            .and_then(seed_of)
            .is_some(),
        "{}",
        unselected.stderr
    );
    assert_eq!(
        unselected.stdout,
        "test result: ok. 0 passed; 0 failed; 1 filtered out\n"
    );

    // Under `--format json` it is a note line after the diagnostics'.
    let json = package.cheby(&[
        "test",
        "--no-failure-file",
        "--format",
        "json",
        "--seed",
        "random",
    ]);
    assert_eq!(json.status, Some(0), "{}", json.stderr);
    let found = lines(&json.stderr);
    let kinds: Vec<&str> = found.iter().map(|d| d["type"].as_str().unwrap()).collect();
    assert_eq!(kinds.last(), Some(&"note"), "{}", json.stderr);
    assert!(kinds.contains(&"diagnostic"), "{}", json.stderr);
    let message = found.last().unwrap()["message"].as_str().unwrap();
    assert!(seed_of(message).is_some(), "{message}");

    // A fixed seed writes no note.
    let fixed = package.cheby(&["test", "--no-failure-file", "--seed", "5"]);
    assert_eq!(fixed.status, Some(0), "{}", fixed.stderr);
    assert!(!fixed.stderr.contains("note: seed"), "{}", fixed.stderr);

    // A compile error stops the command before the note.
    std::fs::write(
        package.main(),
        "//! Broken.\n\ntest \"t\" {\n  assert 1 == \"one\"\n}\n",
    )
    .unwrap();
    let broken = package.cheby(&["test", "--no-failure-file", "--seed", "random"]);
    assert_eq!(broken.status, Some(1), "{}", broken.stderr);
    assert!(broken.stderr.contains("error["), "{}", broken.stderr);
    assert!(!broken.stderr.contains("note: seed"), "{}", broken.stderr);

    // A single file has no failure file to prune.
    std::fs::write(package.root().join("probe.cheby"), WARNS).unwrap();
    let single = package.cheby(&["test", "probe.cheby", "--prune-failures"]);
    assert_eq!(single.status, Some(1), "{}", single.stderr);
    assert_eq!(
        single.stderr,
        "error: a single file has no `cheby.failures`\n"
    );
}

/// A labelled property that passes and one that fails, printing in its
/// body.
const PROPERTIES: &str = "//! Properties.

import std::gen
import std::io
import std::property

test \"labelled\" {
  use n <- property::for_all(gen::int_between(0, 9))
  property::label(\"all\")
  assert n <= 9
}

test \"fails\" {
  use n <- property::for_all(gen::int_between(0, 100))
  property::label(\"all\")
  io::println(\"saw {n}\")
  assert n < 50
}
";

/// Under `--format json` a failing property's report is its test's
/// `failure` text, the block without a `panicked at` line of its own, and
/// the label table and the output of the reported run are in `stdout`; no
/// key holds the seed, the token or the draws. A passing property's table
/// is in its test's `stdout`, and `--report-failures-only` drops it with
/// the test's line (D-1825, D-1962, D-1981).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_property_s_report_and_table_are_in_its_json_line() {
    let package = Package::new(PROPERTIES);
    let out = package.cheby(&["test", "--no-failure-file", "--format", "json"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let found = lines(&out.stdout);
    let test = |name: &str| {
        found
            .iter()
            .find(|line| line["type"] == "test" && line["name"] == name)
            .unwrap_or_else(|| panic!("no line of {name}: {}", out.stdout))
    };
    let labelled = test("labelled");
    assert_eq!(labelled["outcome"], "passed");
    assert_eq!(labelled["stdout"], "  100% all\n");
    let fails = test("fails");
    assert_eq!(fails["outcome"], "failed");
    let failure = fails["failure"].as_str().unwrap();
    assert!(failure.starts_with("property failed after "), "{failure}");
    assert!(
        failure.contains("\n  draw at src/main.cheby:14:12: 50\n"),
        "{failure}"
    );
    assert!(failure.contains("\nseed: 0  replay: "), "{failure}");
    // The reported run's line, then the table, which counts the cases that ran.
    let stdout = fails["stdout"].as_str().unwrap();
    assert!(stdout.starts_with("saw 50\n  100% all\n"), "{stdout}");
    assert_eq!(stdout.matches("saw ").count(), 1, "{stdout}");
    for key in ["seed", "replay", "draws"] {
        assert!(fails.get(key).is_none(), "{key}: {}", out.stdout);
    }

    let only = package.cheby(&[
        "test",
        "--no-failure-file",
        "--format",
        "json",
        "--report-failures-only",
    ]);
    assert_eq!(only.status, Some(1), "{}", only.stderr);
    let names: Vec<String> = lines(&only.stdout)
        .iter()
        .filter(|line| line["type"] == "test")
        .map(|line| line["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["fails"], "{}", only.stdout);
}

/// The notes of the failure file are `{"type":"note"}` lines after the
/// summary, a stale entry's naming its token, and a failure file that does
/// not parse or cannot be read is one `{"type":"error"}` line with status 1,
/// before any test is compiled; the system's text of an unreadable one is
/// not pinned (D-1828, D-1829, D-1975, D-1981, D-2004).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn the_failure_file_s_notes_and_errors_are_json_lines() {
    let package = Package::new(WARNS);
    let failures = package.root().join("cheby.failures");
    std::fs::write(&failures, "[app \"gone\" 1]\nreplay: AQAA\n").unwrap();
    let stale = package.cheby(&["test", "--format", "json"]);
    assert_eq!(stale.status, Some(0), "{}", stale.stderr);
    let found = lines(&stale.stderr);
    let last = found.last().unwrap();
    assert_eq!(last["type"], "note", "{}", stale.stderr);
    assert_eq!(
        last["message"],
        "stale entry in cheby.failures: [app \"gone\" 1] replay: AQAA"
    );
    let summary = lines(&stale.stdout);
    assert_eq!(summary.last().unwrap()["type"], "summary");

    std::fs::write(&failures, "draw: 1\n").unwrap();
    let broken = package.cheby(&["test", "--format", "json"]);
    assert_eq!(broken.status, Some(1), "{}", broken.stderr);
    assert_eq!(broken.stdout, "");
    let found = lines(&broken.stderr);
    let errors: Vec<&Value> = found
        .iter()
        .filter(|line| line["type"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{}", broken.stderr);
    assert_eq!(
        errors[0]["message"],
        "cheby.failures:1: a `draw:` line outside an entry"
    );
    assert!(
        found.iter().all(|line| line["type"] != "diagnostic"),
        "{}",
        broken.stderr
    );

    std::fs::remove_file(&failures).unwrap();
    std::fs::create_dir(&failures).unwrap();
    let unreadable = package.cheby(&["test", "--format", "json"]);
    assert_eq!(unreadable.status, Some(1), "{}", unreadable.stderr);
    assert_eq!(unreadable.stdout, "");
    let found = lines(&unreadable.stderr);
    let errors: Vec<&Value> = found
        .iter()
        .filter(|line| line["type"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{}", unreadable.stderr);
    let message = errors[0]["message"].as_str().unwrap();
    assert!(
        message.starts_with("cannot read cheby.failures: "),
        "{message}"
    );
    assert!(
        found.iter().all(|line| line["type"] != "diagnostic"),
        "{}",
        unreadable.stderr
    );
    let text = package.cheby(&["test"]);
    assert_eq!(text.status, Some(1), "{}", text.stderr);
    assert!(
        text.stderr
            .starts_with("error: cannot read cheby.failures: "),
        "{}",
        text.stderr
    );
}
