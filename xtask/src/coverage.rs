//! `cargo xtask coverage`: which decisions that the spec cites a test
//! names, which stand in the list of decisions no test can pin, and which
//! have neither (D-292, D-2487). It fails on a decision with neither, unless
//! [`GAPS`] names the package of milestone M6 that will bring its test
//! (D-2981).
//!
//! A test names a decision in its `@decisions` header: a UI test's
//! (`src/main.cheby` of a package test), a REPL transcript's (D-638), a
//! language server test's (D-1428), and a Rust test's, a
//! `// @decisions: D-NNN, …` line among the comments and attributes of a
//! `#[test]` function (D-2830), and a test of the JavaScript runtime's, the
//! same line among the comments above its `test(` (D-2980). [`UNTESTABLE`] lists the others with the
//! reason no test can pin them, and the command fails when an entry of it
//! is not a decision the log holds, is not cited in the spec, or is named
//! by a test (D-2829). An entry of [`GAPS`] is checked the same way, and
//! fails too once the plan's status says that its package is done.

use std::collections::BTreeSet;
use std::path::Path;

use cheby_test_support::{decisions as numbers, ui};

/// The list of decisions that no test can pin, from the repository root.
pub(crate) const UNTESTABLE: &str = "tests/untestable.toml";

/// The list of decisions whose test comes with a package that is not built
/// yet, from the repository root (D-2981).
pub(crate) const GAPS: &str = "tests/coverage-gaps.toml";

/// The plan whose packages [`GAPS`] names, from the repository root.
pub(crate) const PLAN: &str = "docs/plan/m6-v1.md";

/// The directory of the JavaScript runtime's tests, from the repository root.
pub(crate) const JS_TESTS: &str = "runtime-js/tests";

/// The directories whose Rust sources hold tests.
const RUST_DIRS: [&str; 4] = ["bench", "crates", "tests", "xtask"];

pub(crate) fn run(root: &Path) -> Result<(), String> {
    let spec = cheby_test_support::files_with_extension(&root.join("docs/spec"), "md")
        .map_err(|e| e.to_string())?;
    let mut cited = BTreeSet::new();
    for file in spec {
        cited.extend(numbers::mentioned_in(&read(&file)?));
    }
    let covered = covered(root)?;
    let log_text = read(&root.join(crate::decisions::log::PATH))?;
    let in_log: BTreeSet<u32> = crate::decisions::log::Log::parse(&log_text)
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect();
    let listed = entries(UNTESTABLE, "reason", &read(&root.join(UNTESTABLE))?)?;
    let waiting = entries(GAPS, "package", &read(&root.join(GAPS))?)?;
    let mut errors = list_errors(UNTESTABLE, &listed, &in_log, &cited, &covered);
    errors.extend(list_errors(GAPS, &waiting, &in_log, &cited, &covered));
    let listed: BTreeSet<u32> = listed.iter().map(|&(n, _)| n).collect();
    errors.extend(package_errors(
        &waiting,
        &listed,
        &Packages::of(&read(&root.join(PLAN))?),
    ));
    let tested: Vec<_> = cited.intersection(&covered).copied().collect();
    let gap: Vec<_> = cited
        .iter()
        .filter(|&n| {
            !covered.contains(n) && !listed.contains(n) && !waiting.iter().any(|(w, _)| w == n)
        })
        .copied()
        .collect();
    let unknown: Vec<_> = covered.difference(&cited).copied().collect();
    println!(
        "D-number coverage: {}/{} decisions cited in the spec have a test",
        tested.len(),
        cited.len()
    );
    println!(
        "{} more stand in {UNTESTABLE} with the reason no test can pin them, {} wait in {GAPS} for \
         a package's test, and {} have none of these",
        listed.len(),
        waiting.len(),
        gap.len()
    );
    // Plan-level and tooling decisions may be tested without being cited
    // in the spec, so this is informative only.
    print_wrapped("named by tests but not cited in the spec", &unknown);
    if !gap.is_empty() {
        let gap: Vec<_> = gap.iter().map(|&n| numbers::format(n)).collect();
        errors.push(format!(
            "no test names {}, which the spec cites: name each in the `@decisions` line of a test \
             that fails when the decision is broken, or give the reason no test can in {UNTESTABLE}",
            gap.join(", ")
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n  "))
    }
}

/// The decisions that some test names in its header.
fn covered(root: &Path) -> Result<BTreeSet<u32>, String> {
    let mut covered = BTreeSet::new();
    for test in ui::all(root)? {
        covered.extend(test.header.decisions);
    }
    // REPL transcripts pin decisions through their header too (D-638).
    let transcripts = root.join("tests/repl");
    for path in cheby_test_support::files_with_extension(&transcripts, "repl")
        .map_err(|e| format!("{}: {e}", transcripts.display()))?
    {
        let header = cheby_test_support::repl::Header::of(&read(&path)?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        covered.extend(header.decisions);
    }
    // So do the language server's golden tests (D-1352, D-1428).
    for test in cheby_test_support::lsp::case::all(root)? {
        covered.extend(test.header?.decisions);
    }
    // And Rust tests (D-2830).
    for dir in RUST_DIRS {
        let dir = root.join(dir);
        for path in cheby_test_support::files_with_extension(&dir, "rs")
            .map_err(|e| format!("{}: {e}", dir.display()))?
        {
            covered.extend(
                rust_test_decisions(&read(&path)?)
                    .map_err(|e| format!("{}: {e}", path.display()))?,
            );
        }
    }
    // And the JavaScript runtime's (D-2980).
    let dir = root.join(JS_TESTS);
    for path in cheby_test_support::files_with_extension(&dir, "mjs")
        .map_err(|e| format!("{}: {e}", dir.display()))?
    {
        covered.extend(
            js_test_decisions(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?,
        );
    }
    Ok(covered)
}

/// The decisions that the `// @decisions:` lines of a JavaScript file's
/// tests name (D-2980). Such a line is one of the comment lines directly
/// above a line that starts with `test(`.
///
/// # Errors
///
/// A line that is not above a test, or whose value is not a list of
/// `D-NNN`, with its number.
fn js_test_decisions(text: &str) -> Result<BTreeSet<u32>, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = BTreeSet::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(value) = line.trim().strip_prefix("// @decisions:") else {
            continue;
        };
        let at = i.saturating_add(1);
        let below = lines
            .iter()
            .skip(at)
            .map(|line| line.trim_start())
            .find(|line| !line.starts_with("//"));
        if !below.is_some_and(|line| line.starts_with("test(")) {
            return Err(format!(
                "line {at}: `// @decisions:` stands among the comments directly above a `test(`"
            ));
        }
        add_numbers(value, at, &mut found)?;
    }
    Ok(found)
}

/// Adds the decisions of `value`, the list of a `// @decisions:` line with
/// the number `at`.
fn add_numbers(value: &str, at: usize, found: &mut BTreeSet<u32>) -> Result<(), String> {
    for d in value.split(',') {
        found.insert(numbers::parse(d).map_err(|e| format!("line {at}: {e}"))?);
    }
    Ok(())
}

/// The decisions that the `// @decisions:` lines of `text`'s `#[test]`
/// functions name (D-2830).
///
/// A run is a sequence of lines that are each a comment or an attribute,
/// with an attribute's lines up to the bracket that closes it. A
/// `// @decisions:` line counts when its run holds `#[test]`, so the
/// directive sits with a test's doc comment and attributes. One in another
/// run, such as a test input's header inside a string, counts for nothing.
///
/// # Errors
///
/// A counted line whose value is not a list of `D-NNN`, with its line.
fn rust_test_decisions(text: &str) -> Result<BTreeSet<u32>, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = BTreeSet::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        if !starts_run(line) {
            i = i.saturating_add(1);
            continue;
        }
        let mut is_test = false;
        let mut directives = Vec::new();
        while let Some(line) = lines.get(i).map(|l| l.trim()) {
            if let Some(value) = line.strip_prefix("// @decisions:") {
                directives.push((i, value));
            } else if line.starts_with("#[") {
                is_test |= line == "#[test]";
                // An attribute may span lines; skip to its closing bracket.
                let mut depth = 0_i32;
                loop {
                    let part = lines.get(i).copied().unwrap_or_default();
                    for c in part.chars() {
                        match c {
                            '[' => depth = depth.saturating_add(1),
                            ']' => depth = depth.saturating_sub(1),
                            _ => {}
                        }
                    }
                    if depth <= 0 || i.saturating_add(1) >= lines.len() {
                        break;
                    }
                    i = i.saturating_add(1);
                }
            } else if !line.starts_with("//") {
                break;
            }
            i = i.saturating_add(1);
        }
        if !is_test {
            continue;
        }
        for (at, value) in directives {
            add_numbers(value, at.saturating_add(1), &mut found)?;
        }
    }
    Ok(found)
}

/// Whether `line` starts a run of comments and attributes.
fn starts_run(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("//") || line.starts_with("#[")
}

/// The entries of [`UNTESTABLE`] or [`GAPS`], the list `file`, each a
/// decision with its reason or its package, which `what` names, in the
/// file's order.
fn entries(file: &str, what: &str, text: &str) -> Result<Vec<(u32, String)>, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| format!("{file}: {e}"))?;
    table
        .into_iter()
        .map(|(key, value)| {
            let n = numbers::parse(&key).map_err(|e| format!("{file}: {e}"))?;
            let Some(text) = value.as_str() else {
                return Err(format!(
                    "{file}: the {what} of {key} is a {}, not a string",
                    value.type_str()
                ));
            };
            if text.trim().is_empty() {
                return Err(format!("{file}: {key} has an empty {what}"));
            }
            Ok((n, text.to_owned()))
        })
        .collect()
}

/// What is wrong with the entries of the list `file`: one that is out of
/// order, is not an entry of the log, is not cited in the spec, or is named
/// by a test, so that the list never hides a covered decision (D-2829).
fn list_errors(
    file: &str,
    listed: &[(u32, String)],
    in_log: &BTreeSet<u32>,
    cited: &BTreeSet<u32>,
    covered: &BTreeSet<u32>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut last = None;
    for &(n, _) in listed {
        let d = numbers::format(n);
        if last.is_some_and(|last| last >= n) {
            errors.push(format!("{file}: {d} is out of order: the entries rise"));
        }
        last = Some(n);
        if !in_log.contains(&n) {
            errors.push(format!("{file}: {d} is not an entry of the decision log"));
        } else if !cited.contains(&n) {
            errors.push(format!("{file}: {d} is not cited in the spec"));
        } else if covered.contains(&n) {
            errors.push(format!("{file}: {d} is named by a test"));
        }
    }
    errors
}

/// The packages of the plan.
struct Packages {
    /// The first cell of each row of the plan's tables.
    known: BTreeSet<String>,
    /// Those that the `Status` section says are done.
    done: BTreeSet<String>,
}

impl Packages {
    /// Reads the plan's text. The status says that packages are done with a
    /// sentence that starts with their names and `is done:`, `are done:` or
    /// either with `too`, such as `F2.5 and F2.6 are done: …`. Any other
    /// sentence, such as `L1 is done on Linux, …` or `H6 is done in part: …`,
    /// says no such thing.
    fn of(text: &str) -> Self {
        let known = text
            .lines()
            .filter_map(|line| line.strip_prefix("| ")?.split(" |").next())
            .map(|cell| cell.trim().to_owned())
            .collect();
        let status = text
            .split_once("\n## Status\n")
            .map_or("", |(_, rest)| rest)
            .split("\n## ")
            .next()
            .unwrap_or_default();
        let mut done = BTreeSet::new();
        for sentence in status.lines().flat_map(|line| line.split(". ")) {
            let names = [" is done:", " are done:", " is done too:", " are done too:"]
                .iter()
                .find_map(|end| Some(sentence.split_once(end)?.0));
            if let Some(names) = names {
                done.extend(
                    names
                        .split(", ")
                        .flat_map(|part| part.split(" and "))
                        .map(|name| name.trim().to_owned()),
                );
            }
        }
        Self { known, done }
    }
}

/// What is wrong with the packages of [`GAPS`]'s entries: one that the plan
/// does not have, one that is done, so that its test is due, and a decision
/// that [`UNTESTABLE`] lists too (D-2981).
fn package_errors(
    waiting: &[(u32, String)],
    listed: &BTreeSet<u32>,
    packages: &Packages,
) -> Vec<String> {
    let mut errors = Vec::new();
    for (n, package) in waiting {
        let d = numbers::format(*n);
        if listed.contains(n) {
            errors.push(format!("{GAPS}: {d} stands in {UNTESTABLE} too"));
        }
        if !packages.known.contains(package) {
            errors.push(format!(
                "{GAPS}: {d} waits for `{package}`, which is not a package of {PLAN}"
            ));
        } else if packages.done.contains(package) {
            errors.push(format!(
                "{GAPS}: {d} waits for {package}, which is done: its test is due"
            ));
        }
    }
    errors
}

fn print_wrapped(label: &str, numbers: &[u32]) {
    if numbers.is_empty() {
        return;
    }
    println!("{label} ({}):", numbers.len());
    for chunk in numbers.chunks(12) {
        let line: Vec<_> = chunk.iter().map(|&n| numbers::format(n)).collect();
        println!("  {}", line.join(" "));
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        PLAN, Packages, UNTESTABLE, entries, js_test_decisions, list_errors, package_errors,
        rust_test_decisions,
    };

    /// A `// @decisions:` line counts among a `#[test]` function's
    /// comments and attributes, a multi-line attribute included, and
    /// nowhere else (D-2830).
    // @decisions: D-2830
    #[test]
    fn rust_tests_name_decisions_in_their_header() {
        // Built from lines, so that no line of this file is a directive.
        let text = [
            "/// Doc.",
            "// @decisions: D-073, D-1000",
            "#[test]",
            "fn a() {}",
            "",
            "#[cfg_attr(",
            "    windows,",
            "    ignore = \"no JIT\"",
            ")]",
            "// @decisions: D-074",
            "#[test]",
            "fn b() {}",
            "",
            "// @decisions: D-075",
            "fn not_a_test() {}",
            "",
            "    let input = r#\"// @mode: run-pass",
            "// @decisions: D-076",
            "//! Doc.",
            "\"#;",
        ]
        .join("\n");
        assert_eq!(
            rust_test_decisions(&text),
            Ok(BTreeSet::from([73, 74, 1000]))
        );
        assert!(rust_test_decisions("// @decisions: D-1\n#[test]\nfn a() {}\n").is_err());
    }

    /// The list's entries rise, name decisions of the log that the spec
    /// cites, and none that a test names (D-2829).
    // @decisions: D-2829
    #[test]
    fn the_list_of_reasons_is_checked() {
        let read = |text| entries("list.toml", "reason", text);
        let listed =
            read("D-001 = \"a\"\nD-003 = \"b\"\nD-002 = \"c\"\nD-004 = \"d\"\nD-005 = \"e\"\n")
                .unwrap();
        let in_log = BTreeSet::from([1, 2, 3, 4]);
        let cited = BTreeSet::from([1, 2, 3, 5]);
        let covered = BTreeSet::from([3]);
        assert_eq!(
            list_errors("list.toml", &listed, &in_log, &cited, &covered),
            [
                "list.toml: D-003 is named by a test",
                "list.toml: D-002 is out of order: the entries rise",
                "list.toml: D-004 is not cited in the spec",
                "list.toml: D-005 is not an entry of the decision log",
            ]
        );
        assert!(read("D-001 = \" \"\n").is_err());
        assert!(read("D-001 = 1\n").is_err());
        assert!(read("D-1 = \"a\"\n").is_err());
    }

    /// A `// @decisions:` line of a JavaScript test stands among the
    /// comments directly above its `test(`, and anywhere else is an error
    /// (D-2980).
    // @decisions: D-2980
    #[test]
    fn javascript_tests_name_decisions_above_them() {
        let text = "// About the test.\n// @decisions: D-073, D-1000\n// More.\ntest(\"a\", () => {});\n\n\
                    // @decisions: D-074\ntest(\n  \"b\",\n  () => {},\n);\n\ntest(\"c\", () => {});\n";
        assert_eq!(js_test_decisions(text), Ok(BTreeSet::from([73, 74, 1000])));
        for misplaced in [
            "// @decisions: D-073\nconst n = 1;\n",
            "// @decisions: D-073\n\ntest(\"a\", () => {});\n",
            "// @decisions: D-073",
            "// @decisions: 73\ntest(\"a\", () => {});\n",
        ] {
            assert!(js_test_decisions(misplaced).is_err(), "{misplaced}");
        }
    }

    /// A decision that waits for a package is an error once the plan says
    /// that the package is done, and so is a package the plan does not have
    /// (D-2981).
    // @decisions: D-2981
    #[test]
    fn a_gap_waits_for_a_package_that_is_not_done() {
        let plan = "# Plan\n\n| #   | Package |\n| --- | ------- |\n| F1  | One.    |\n| F2.1 | Two. |\n\
                    | L1  | Three.  |\n\n## Status\n\nF1 and F2.1 are done: both. L1 is done on Linux, \
                    so far.\n\n## Exit\n\nL1 is done: not a status.\n";
        let packages = Packages::of(plan);
        assert_eq!(
            packages.done,
            BTreeSet::from(["F1".to_owned(), "F2.1".to_owned()])
        );
        let waiting = [(1, "L1"), (2, "F1"), (3, "F2.1"), (4, "Z9")]
            .map(|(n, package)| (n, package.to_owned()));
        assert_eq!(
            package_errors(&waiting, &BTreeSet::from([1]), &packages),
            [
                "tests/coverage-gaps.toml: D-001 stands in tests/untestable.toml too",
                "tests/coverage-gaps.toml: D-002 waits for F1, which is done: its test is due",
                "tests/coverage-gaps.toml: D-003 waits for F2.1, which is done: its test is due",
                "tests/coverage-gaps.toml: D-004 waits for `Z9`, which is not a package of \
                 docs/plan/m6-v1.md",
            ]
        );
    }

    /// The sentences of the real plan's status are read: a name in one of
    /// them is a package's or a wave table's (D-2981).
    #[test]
    fn the_plans_status_names_its_packages() {
        let root = cheby_test_support::repo_root();
        let packages = Packages::of(&super::read(&root.join(PLAN)).unwrap());
        for name in ["F1", "F2.1", "F3.2", "F14", "H9", "R1"] {
            assert!(packages.done.contains(name), "{name}: {:?}", packages.done);
        }
        let unknown: Vec<_> = packages.done.difference(&packages.known).collect();
        assert!(unknown.is_empty(), "{unknown:?}");
        assert!(root.join(UNTESTABLE).is_file());
    }
}
