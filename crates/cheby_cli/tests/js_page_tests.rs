//! The tests of a page (D-2457) give what `cheby test --target js` gives.
//!
//! A host without a test process, such as the playground's page, builds a
//! package's tests with `cheby_driver::prepare_test_page_cached` into one ES
//! module, and runs them with its `run`. Here Node runs that module, and the
//! report made from what it gives, in the form of D-541, must equal the
//! output of `cheby test --target js`: the tests' output and lines, a
//! property's report, the failure blocks and the summary, with the examples
//! that the check alone judges among them.
//!
//! A machine that has no `node` skips the test with a note. Windows runs
//! none of it until M6, as `js_test` does: there, `std::digest` ends the
//! program that the comparison runs (D-2130).
#![cfg(not(windows))]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_driver::cache::{BuildId, CacheEnv, CacheLog};
use cheby_driver::{Cache, PageTests, PreparedTests, TestOptions};
use cheby_test_support::process;
use serde_json::Value;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TMP: &str = env!("CARGO_TARGET_TMPDIR");

const CALC: &str = r#"//! Tests that pass, fail, print and hold a property.

import std::gen
import std::io
import std::property

/// Doubles `x`.
///
/// ```cheby
/// import tests::calc
///
/// assert calc::double(2) == 4
/// ```
///
/// ```cheby,should_panic
/// panic as "boom"
/// ```
///
/// ```cheby,no_run
/// import tests::calc
///
/// assert calc::double(1) == 3
/// ```
pub fn double(x: Int) -> Int {
  x * 2
}

test "passes" {
  assert double(2) == 4
}

test "fails" {
  assert double(3) == 7
}

test "a property that fails" {
  use x <- property::for_all(gen::int())
  assert double(x) == x + x
}

test "a property that holds" {
  use x <- property::for_all(gen::int_between(-1000, 1000))
  assert double(x) == x + x
}

test "prints" {
  io::println("hello from a test")
  io::eprintln("and to standard error")
}
"#;

const OTHER: &str = r#"//! A second module.

test "in another module" {
  assert 1 + 1 == 2
}
"#;

/// The module that runs a page's tests, as the page would: the bundle's
/// path is in `PAGE_TESTS`, so that the bundle does not take itself for
/// the program that Node runs.
const RUNNER: &str = r#"
const { run } = await import(new URL(process.env.PAGE_TESTS, "file://").href);
const outputs = [];
const failures = await run({
  // Standard error is not part of the report on standard output.
  onOutput: (i, text, isError) => {
    if (!isError) outputs[i] = (outputs[i] ?? "") + text;
  },
});
process.stdout.write(JSON.stringify({ failures, outputs }));
"#;

fn has_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Writes the package under `root`.
fn package(root: &Path) -> std::io::Result<PathBuf> {
    let dir = root.join("tests");
    std::fs::create_dir_all(dir.join("src"))?;
    std::fs::write(
        dir.join("cheby.toml"),
        "name = \"tests\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(dir.join("src/calc.cheby"), CALC)?;
    std::fs::write(dir.join("src/other.cheby"), OTHER)?;
    Ok(dir)
}

/// What `cheby test --target js` prints, with `filter`.
fn cli(dir: &Path, cache: &Path, filter: Option<&str>) -> Result<String, String> {
    let mut cmd = Command::new(CHEBY);
    cmd.args(["test", "--target", "js", "--no-failure-file"])
        .args(filter)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("CHEBY_CACHE", cache)
        .env("TMPDIR", Path::new(TMP));
    let timeout = process::scaled_timeout(Duration::from_secs(120))?;
    Ok(process::run(cmd, None, timeout)?.stdout)
}

/// The report of a page's run of `page`, as D-541 writes it.
fn page(dir: &Path, cache: &Path, filter: Option<&str>) -> Result<String, String> {
    let env = CacheEnv {
        cheby_cache: Some(cache.as_os_str().to_owned()),
        ..CacheEnv::default()
    };
    let (cache, _) =
        Cache::open(&env, BuildId([7; 16]), CacheLog::from_var(None)).map_err(|e| e.to_string())?;
    let options = TestOptions {
        filter: filter.map(str::to_owned),
        ..TestOptions::default()
    };
    let prepared = cheby_driver::prepare_test_page_cached(dir, &options, &cache)
        .map_err(|e| e.message().to_owned())?;
    let page = match prepared {
        PreparedTests::CompileFailed(out) => return Err(out.render()),
        PreparedTests::Ready(program) => program.into_page(),
    };
    let ran = match &page.program {
        Some(program) => run(dir, program)?,
        None => Value::Null,
    };
    Ok(report(&page, &ran))
}

/// Runs the bundle `program` on Node, and gives what the runner wrote.
fn run(dir: &Path, program: &str) -> Result<Value, String> {
    let bundle = dir.join("page-tests.mjs");
    let runner = dir.join("runner.mjs");
    std::fs::write(&bundle, program).map_err(|e| e.to_string())?;
    std::fs::write(&runner, RUNNER).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("node");
    cmd.arg(&runner).current_dir(dir).env("PAGE_TESTS", &bundle);
    let timeout = process::scaled_timeout(Duration::from_secs(120))?;
    let out = process::run(cmd, None, timeout)?;
    serde_json::from_str(&out.stdout).map_err(|e| format!("{e}: {}{}", out.stdout, out.stderr))
}

/// The report of D-541 of a run of `page` that gave `ran`.
fn report(page: &PageTests, ran: &Value) -> String {
    let at = |key: &str, i: usize| ran.get(key).and_then(|all| all.get(i));
    let mut rows: Vec<(String, String, Option<String>, String)> = Vec::new();
    let mut judged = page.judged.iter().peekable();
    for (i, test) in page.tests.iter().enumerate() {
        while let Some((_, one, failure)) = judged.next_if(|(after, _, _)| *after <= i) {
            rows.push((
                one.module.clone(),
                one.name.clone(),
                failure.clone(),
                String::new(),
            ));
        }
        let failure = at("failures", i).and_then(Value::as_str).map(str::to_owned);
        let failure = match (test.should_panic, failure) {
            (false, failure) => failure,
            (true, None) => Some(cheby_driver::PageTest::NO_PANIC.to_owned()),
            (true, Some(text)) if text.starts_with("panicked at ") => None,
            (true, Some(text)) => Some(text),
        };
        let output = at("outputs", i).and_then(Value::as_str).unwrap_or_default();
        rows.push((
            test.module.clone(),
            test.name.clone(),
            failure,
            output.to_owned(),
        ));
    }
    for (_, one, failure) in judged {
        rows.push((
            one.module.clone(),
            one.name.clone(),
            failure.clone(),
            String::new(),
        ));
    }
    let mut text = String::new();
    for (module, name, failure, output) in &rows {
        let verdict = if failure.is_none() { "ok" } else { "FAILED" };
        let _ = writeln!(text, "{output}test {module} \"{name}\" ... {verdict}");
    }
    for (module, name, failure, _) in &rows {
        if let Some(failure) = failure {
            let _ = write!(text, "\n---- {module} \"{name}\" ----\n{failure}");
        }
    }
    let failed = rows.iter().filter(|row| row.2.is_some()).count();
    let verdict = if failed == 0 { "ok" } else { "FAILED" };
    let _ = writeln!(
        text,
        "{}test result: {verdict}. {} passed; {failed} failed; {} filtered out",
        if rows.is_empty() { "" } else { "\n" },
        rows.len().saturating_sub(failed),
        page.filtered_out
    );
    text
}

#[test]
fn page_tests_report_what_cheby_test_reports() {
    if !has_node() {
        println!("skipped: no `node`");
        return;
    }
    let root = Path::new(TMP).join("js_page_tests");
    let _ = std::fs::remove_dir_all(&root);
    let dir = package(&root).unwrap();
    let mut failures = String::new();
    for filter in [None, Some("property"), Some("nothing matches this")] {
        let cli = cli(&dir, &root.join("cache-cli"), filter).unwrap();
        let page = page(&dir, &root.join("cache-page"), filter).unwrap();
        if cli != page {
            let _ = write!(
                failures,
                "filter {filter:?}:\n--- cheby test\n{cli}\n--- page\n{page}\n\n"
            );
        }
    }
    assert!(failures.is_empty(), "{failures}");
}
