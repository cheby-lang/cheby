//! No model without a differential test, and no change of a modelled
//! function without a look at its model (D-2940).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use super::models;

// What `tests/std_models.rs` runs.
#[path = "../../../tests/std_models/cases.rs"]
#[expect(dead_code, reason = "the integration test reads the rest")]
mod cases;

/// The root of the crate.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

// @decisions: D-2544, D-2545, D-2940
#[test]
fn every_model_has_a_differential_test() {
    let without: Vec<&String> = models()
        .keys()
        .filter(|path| cases::case(path).is_none())
        .collect();
    assert!(
        without.is_empty(),
        "these models have no case in `tests/std_models/cases.rs`: {without:?}"
    );
    for case in cases::CALLS {
        assert!(
            models().contains_key(case.path),
            "`{}` has no model",
            case.path
        );
        assert!(
            !case.exact.is_empty() || !case.known.is_empty(),
            "the case of `{}` proves nothing",
            case.path
        );
    }
}

/// The functions of a module by name: their attributes, signatures and
/// bodies, without their documentation.
fn functions(source: &str) -> BTreeMap<&str, String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(name) = ["pub fn ", "priv fn ", "fn "]
            .iter()
            .find_map(|start| line.strip_prefix(start))
            .and_then(|rest| rest.split(['(', '<']).next())
        else {
            continue;
        };
        let first = (0..i)
            .rev()
            .take_while(|&j| lines[j].starts_with('@'))
            .last()
            .unwrap_or(i);
        let mut text = String::new();
        let mut has_body = false;
        for line in &lines[first..] {
            if line.is_empty() && !has_body {
                break;
            }
            text.push_str(line);
            text.push('\n');
            has_body |= line.ends_with('{');
            if *line == "}" {
                break;
            }
        }
        out.insert(name, text);
    }
    out
}

/// The source of the function `name` and of the functions of its module that
/// it names, in turn.
fn source_of(functions: &BTreeMap<&str, String>, name: &str) -> Option<String> {
    let mut found = BTreeSet::new();
    let mut open = vec![*functions.get_key_value(name)?.0];
    while let Some(name) = open.pop() {
        if !found.insert(name) {
            continue;
        }
        let text = &functions[name];
        open.extend(
            text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter_map(|word| functions.get_key_value(word))
                .map(|(name, _)| *name),
        );
    }
    Some(
        found
            .into_iter()
            .map(|name| functions[name].as_str())
            .collect(),
    )
}

/// The 64-bit FNV-1a hash, which no version of a dependency changes.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The source of each modelled function has the digest of `pins.txt`, which
/// `CHEBY_BLESS=1` rewrites. A kernel's own code is not pinned: the
/// differential tests run it.
// @decisions: D-2940
#[test]
fn a_changed_function_fails_until_its_model_is_read_again() {
    let mut modules: BTreeMap<&str, String> = BTreeMap::new();
    let mut pins = String::from(
        "# The sources of the functions that `src/verify/std_models.rs` models (D-2940).\n",
    );
    for path in models().keys() {
        let (module, name) = path
            .strip_prefix("std::")
            .and_then(|path| path.split_once("::"))
            .expect("a path of std");
        let source = modules.entry(module).or_insert_with(|| {
            let path = root().join(format!("../../std/{module}.cheby"));
            std::fs::read_to_string(path)
                .expect("a module of std")
                .replace("\r\n", "\n")
        });
        let text = source_of(&functions(source), name)
            .unwrap_or_else(|| panic!("std has no function `{path}`"));
        writeln!(pins, "{path} {:016x}", digest(&text)).expect("a string");
    }
    let path = root().join("tests/std_models/pins.txt");
    if std::env::var_os("CHEBY_BLESS").is_some_and(|v| v == "1") {
        std::fs::write(&path, &pins).expect("pins.txt is written");
        return;
    }
    let pinned = std::fs::read_to_string(&path)
        .expect("pins.txt is read")
        .replace("\r\n", "\n");
    let changed: Vec<&str> = pins
        .lines()
        .filter(|line| !pinned.lines().any(|l| l == *line))
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert!(
        changed.is_empty(),
        "the source of these functions changed: {changed:?}\n\
         Read their models in `src/verify/std_models.rs` and `src/verify/encode/models.rs` \
         again, and change them and their cases where the functions now return something else. \
         If what a kernel or a model says changed, raise \
         `cheby_driver::proofs::ENCODING_VERSION`: a line hashes the Cheby body of a function \
         that a proof reads, but neither of these (D-2966). Then write `tests/std_models/pins.txt` again \
         with `CHEBY_BLESS=1 cargo xtask test -E 'binary_id(cheby_cli::bin/cheby)' std_models`."
    );
    assert_eq!(pinned, pins, "`pins.txt` holds a function without a model");
}
