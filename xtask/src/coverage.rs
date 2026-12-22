//! `cargo xtask coverage`: which decisions that the spec cites a test
//! names, which stand in the list of decisions no test can pin, and which
//! have neither (D-292, D-2487).
//!
//! A test names a decision in its `@decisions` header: a UI test's
//! (`src/main.cheby` of a package test), a REPL transcript's (D-638), a
//! language server test's (D-1428), and a Rust test's, a
//! `// @decisions: D-NNN, …` line among the comments and attributes of a
//! `#[test]` function (D-2830). [`UNTESTABLE`] lists the others with the
//! reason no test can pin them, and the command fails when an entry of it
//! is not a decision the log holds, is not cited in the spec, or is named
//! by a test (D-2829).

use std::collections::BTreeSet;
use std::path::Path;

use cheby_test_support::{decisions as numbers, ui};

/// The list of decisions that no test can pin, from the repository root.
pub(crate) const UNTESTABLE: &str = "tests/untestable.toml";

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
    let listed = untestable(&read(&root.join(UNTESTABLE))?)?;
    let errors = list_errors(&listed, &in_log, &cited, &covered);
    let listed: BTreeSet<u32> = listed.iter().map(|&(n, _)| n).collect();
    let tested: Vec<_> = cited.intersection(&covered).copied().collect();
    let gap: Vec<_> = cited
        .iter()
        .filter(|n| !covered.contains(n) && !listed.contains(n))
        .copied()
        .collect();
    let unknown: Vec<_> = covered.difference(&cited).copied().collect();
    println!(
        "D-number coverage: {}/{} decisions cited in the spec have a test",
        tested.len(),
        cited.len()
    );
    println!(
        "{} more stand in {UNTESTABLE} with the reason no test can pin them, and {} have neither",
        listed.len(),
        gap.len()
    );
    // The gap is reported, and fails nothing until it reaches zero (D-2831).
    print_wrapped("neither a test nor a reason", &gap);
    // Plan-level and tooling decisions may be tested without being cited
    // in the spec, so this is informative only.
    print_wrapped("named by tests but not cited in the spec", &unknown);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("{UNTESTABLE}:\n  {}", errors.join("\n  ")))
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
    Ok(covered)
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
            for d in value.split(',') {
                let n =
                    numbers::parse(d).map_err(|e| format!("line {}: {e}", at.saturating_add(1)))?;
                found.insert(n);
            }
        }
    }
    Ok(found)
}

/// Whether `line` starts a run of comments and attributes.
fn starts_run(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("//") || line.starts_with("#[")
}

/// The entries of [`UNTESTABLE`], each a decision with its reason, in the
/// file's order.
fn untestable(text: &str) -> Result<Vec<(u32, String)>, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| format!("{UNTESTABLE}: {e}"))?;
    table
        .into_iter()
        .map(|(key, value)| {
            let n = numbers::parse(&key).map_err(|e| format!("{UNTESTABLE}: {e}"))?;
            let Some(reason) = value.as_str() else {
                return Err(format!(
                    "{UNTESTABLE}: the reason of {key} is a {}, not a string",
                    value.type_str()
                ));
            };
            if reason.trim().is_empty() {
                return Err(format!("{UNTESTABLE}: {key} has an empty reason"));
            }
            Ok((n, reason.to_owned()))
        })
        .collect()
}

/// What is wrong with the list's entries: one that is out of order, is not
/// an entry of the log, is not cited in the spec, or is named by a test, so
/// that the list never hides a covered decision (D-2829).
fn list_errors(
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
            errors.push(format!("{d} is out of order: the entries rise"));
        }
        last = Some(n);
        if !in_log.contains(&n) {
            errors.push(format!("{d} is not an entry of the decision log"));
        } else if !cited.contains(&n) {
            errors.push(format!(
                "{d} is not cited in the spec, so it needs no reason"
            ));
        } else if covered.contains(&n) {
            errors.push(format!("{d} is named by a test, so it needs no reason"));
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

    use super::{list_errors, rust_test_decisions, untestable};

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
        let listed = untestable(
            "D-001 = \"a\"\nD-003 = \"b\"\nD-002 = \"c\"\nD-004 = \"d\"\nD-005 = \"e\"\n",
        )
        .unwrap();
        let in_log = BTreeSet::from([1, 2, 3, 4]);
        let cited = BTreeSet::from([1, 2, 3, 5]);
        let covered = BTreeSet::from([3]);
        assert_eq!(
            list_errors(&listed, &in_log, &cited, &covered),
            [
                "D-003 is named by a test, so it needs no reason",
                "D-002 is out of order: the entries rise",
                "D-004 is not cited in the spec, so it needs no reason",
                "D-005 is not an entry of the decision log",
            ]
        );
        assert!(untestable("D-001 = \" \"\n").is_err());
        assert!(untestable("D-001 = 1\n").is_err());
        assert!(untestable("D-1 = \"a\"\n").is_err());
    }
}
