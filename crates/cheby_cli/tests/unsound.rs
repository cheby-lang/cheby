//! Programs that once made `cheby verify` prove what is not so, or that come
//! close to one that did, each beside a true program that must stay proved
//! (D-2960 to D-2964, D-3000 to D-3006, D-3023, D-3030 to D-3035, D-3044,
//! D-3046, D-3050 to D-3054).
//!
//! A program is a file of `unsound/`, the module `app`, whose parts after a
//! line `// module: NAME` are modules that are not verified, or that are with
//! `// module: NAME (verified)`. Its comments say what to expect of a run
//! with the pinned Z3:
//!
//! - `// verify: LINE`: a line of the manifest's `[verify]` table.
//! - `// unproved: PLACE`: `cheby.proofs` has no line for the place. A
//!   `decreases` has a line in no case, so of one the report must say that it
//!   may not end.
//! - `// proved: PLACE`: it has one.
//! - `// reported: TEXT` and `// not reported: TEXT`: what the report says,
//!   where an obligation has no line.
//! - `// run: EXPR`: what `main` prints. The program must print the same and
//!   fail in the same way with the proof file and without it, for each such
//!   line, natively and on the JavaScript host.
//!
//! A machine without Z3 skips the tests; `CI` has it.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

fn cheby(root: &Path, cache: &Path, args: &[&str], z3: Option<&str>) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    process::clear_inherited(&mut cmd);
    cmd.arg("--color=never")
        .args(args)
        .current_dir(root)
        .env(CACHE_ENV, cache)
        .env_remove("CHEBY_Z3");
    if let Some(z3) = z3 {
        cmd.env("CHEBY_Z3", z3);
    }
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// The builds that every program runs in: native, and JavaScript where there is
/// a host.
fn builds() -> Vec<Vec<&'static str>> {
    let mut out = vec![vec!["run"]];
    match JsHost::from_env().unwrap() {
        Ok(host) => out.push(vec!["run", "--target", "js", "--host", host.name()]),
        Err(why) => {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            eprintln!("native only: {why}");
        }
    }
    out
}

/// What the comments `// WORD: …` of `text` say.
fn said<'a>(text: &'a str, word: &str) -> Vec<&'a str> {
    text.lines()
        .filter_map(|line| {
            line.strip_prefix("// ")?
                .strip_prefix(word)?
                .strip_prefix(": ")
        })
        .collect()
}

/// Proves and runs the program `name`.
fn check(name: &str) {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/unsound");
    let text = std::fs::read_to_string(path.join(format!("{name}.cheby"))).unwrap();
    let dir = FreshDir::create("unsound").unwrap();
    let cache = FreshDir::create("unsound-cache").unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let mut parts = text.split("// module: ");
    let main = parts.next().unwrap();
    let mut verified = vec!["\"app\"".to_owned()];
    for part in parts {
        let (head, source) = part.split_once('\n').unwrap();
        let module = head.strip_suffix(" (verified)").unwrap_or(head);
        if module != head {
            verified.push(format!("\"app::{module}\""));
        }
        std::fs::write(root.join(format!("src/{module}.cheby")), source).unwrap();
    }
    let manifest = format!(
        "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [{}]\n{}\n",
        verified.join(", "),
        said(&text, "verify").join("\n")
    );
    std::fs::write(root.join("cheby.toml"), manifest).unwrap();
    // No clause and no call names `main`, so no line rests on what it runs.
    let runs = |expr: &str| {
        std::fs::write(root.join("src/main.cheby"), main.replace("RUN", expr)).unwrap();
    };
    let all = said(&text, "run");
    runs(all.first().unwrap());

    let out = cheby(root, cache.path(), &["verify"], Some(&z3));
    let report = format!("{}\n{}", out.stderr, out.stdout);
    assert_eq!(
        out.status,
        Some(1),
        "{name}: a wrong clause is proved\n{report}"
    );
    assert!(out.stdout.starts_with("verify `app`"), "{name}: {report}");
    let file = root.join("cheby.proofs");
    let lines = std::fs::read_to_string(&file).unwrap_or_default();
    let has = |place: &str| lines.contains(&format!("{place} "));
    let may_not_end = |function: &str| {
        report.contains(&format!("the recursion of `{function}` may not end"))
            || report.contains(&format!("the measure of `{function}` may not decrease"))
            || function == "outer" && report.contains("the measure of `inner`")
    };
    for place in said(&text, "unproved") {
        if let Some((function, _)) = place.split_once(" decreases ") {
            let (_, function) = function.rsplit_once("::").unwrap();
            assert!(
                may_not_end(function),
                "{name}: `{function}` is said to end\n{report}"
            );
        } else {
            assert!(!has(place), "{name}: {place} is proved\n{lines}\n{report}");
        }
    }
    for said_so in said(&text, "reported") {
        assert!(report.contains(said_so), "{name}: {said_so}\n{report}");
    }
    for said_so in said(&text, "not reported") {
        assert!(!report.contains(said_so), "{name}: {said_so}\n{report}");
    }
    for place in said(&text, "proved") {
        assert!(
            has(place),
            "{name}: {place} is not proved\n{lines}\n{report}"
        );
    }

    let builds = builds();
    for expr in all {
        runs(expr);
        for args in &builds {
            std::fs::write(&file, &lines).unwrap();
            let with = cheby(root, cache.path(), args, None);
            std::fs::remove_file(&file).unwrap();
            let without = cheby(root, cache.path(), args, None);
            assert_eq!(
                (with.status, &with.stdout, &with.stderr),
                (without.status, &without.stdout, &without.stderr),
                "{name}: the proofs change what `{expr}` does in {args:?}\n{lines}"
            );
        }
    }
}

macro_rules! programs {
    ($($(#[$doc:meta])* $name:ident)*) => {
        $($(#[$doc])*
        // @decisions: D-2960, D-2961, D-2962, D-2963, D-2964, D-2965
        // @decisions: D-3000, D-3001, D-3002, D-3003, D-3004, D-3005, D-3006, D-3007, D-3023
        // @decisions: D-2577, D-2994, D-2995, D-2996, D-2999
        // @decisions: D-3030, D-3031, D-3032, D-3033, D-3034, D-3035
        // @decisions: D-3042, D-3044, D-3046, D-3049
        // @decisions: D-3050, D-3051, D-3052, D-3053, D-3054
        #[test]
        #[cfg_attr(
            windows,
            ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
        )]
        fn $name() {
            check(stringify!($name));
        })*

        /// Every file of `unsound/` is run.
        #[test]
        fn every_program_is_run() {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/unsound");
            let mut files: Vec<String> = std::fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            files.sort();
            let mut names = [$(concat!(stringify!($name), ".cheby")),*];
            names.sort_unstable();
            assert_eq!(files, names);
        }
    };
}

programs! {
    no_values
    recursive_neg
    recursive_compare
    recursive_values
    ends_by_its_alias
    ends_by_its_invariant
    ends_by_an_assertion
    ends_by_a_panic
    ends_by_a_contract
    ends_by_a_constant
    last_characters
    a_check_in_a_clause
    overflow_in_a_definition
    overflow_in_a_condition
    unnamed_parameters
    last_accumulators
    order_of_a_map
    order_at_the_strict_level
    ends_through_a_package
    functions_beside_unknown_ones
    pairs_that_break
    calls_through_a_bound
    pairs_in_a_circle
    pairs_by_the_law
    trees_that_compare
    laws_in_a_clause
    pairs_that_fall
    last_arms
    trees
    endless_types
    parts_of_trees
    many_facts
    promises_in_a_clause
    promises_left_out
    promises_by_other_ways
    closures_by_name
}
