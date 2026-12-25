//! Programs that once made `cheby verify` prove what is not so, or that come
//! close to one that did, each beside a true program that must stay proved
//! (D-2960 to D-2964, D-3000 to D-3006, D-3023, D-3030 to D-3035, D-3044,
//! D-3046, D-3050 to D-3054, D-3056 to D-3058, D-3070, D-3074, D-3085,
//! D-3090 to D-3095, D-3098).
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

use std::fmt::Write as _;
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

/// What two runs of one program with `args` have in common of `stderr`: all
/// of it, but on a JavaScript host only the message of a stack overflow.
/// Which frame hits the end of the stack depends there on how many of them
/// the host has optimized by then.
fn comparable<'a>(args: &[&str], stderr: &'a str) -> &'a str {
    let overflow = stderr.lines().find(|line| *line == "stack overflow");
    match overflow {
        Some(message) if args.contains(&"js") => message,
        _ => stderr,
    }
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

/// Proves and runs the program `name`, which has a wrong clause.
fn check(name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/unsound");
    let text = std::fs::read_to_string(path.join(format!("{name}.cheby"))).unwrap();
    check_program(name, &text, Some(1));
}

/// Writes the package that `text` describes to `root`, all but `main.cheby`,
/// whose text it returns.
fn write_program<'a>(root: &Path, text: &'a str) -> &'a str {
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
        said(text, "verify").join("\n")
    );
    std::fs::write(root.join("cheby.toml"), manifest).unwrap();
    main
}

/// Proves and runs the program `text`. `status` is what `cheby verify` must
/// exit with, when that says something.
fn check_program(name: &str, text: &str, status: Option<i32>) {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let dir = FreshDir::create("unsound").unwrap();
    let cache = FreshDir::create("unsound-cache").unwrap();
    let root = dir.path();
    let main = write_program(root, text);
    // No clause and no call names `main`, so no line rests on what it runs. It
    // has none of its own when the first call has no precondition.
    let runs = |expr: &str| {
        std::fs::write(root.join("src/main.cheby"), main.replace("RUN", expr)).unwrap();
    };
    let all = said(text, "run");
    runs(all.first().unwrap());

    let out = cheby(root, cache.path(), &["verify"], Some(&z3));
    let report = format!("{}\n{}", out.stderr, out.stdout);
    if status.is_some() {
        assert_eq!(
            out.status, status,
            "{name}: a wrong clause is proved\n{report}"
        );
    }
    assert!(out.stdout.starts_with("verify `app`"), "{name}: {report}");
    let file = root.join("cheby.proofs");
    let lines = std::fs::read_to_string(&file).unwrap_or_default();
    let has = |place: &str| lines.contains(&format!("{place} "));
    let may_not_end = |function: &str| {
        report.contains(&format!("the recursion of `{function}` may not end"))
            || report.contains(&format!("the measure of `{function}` may not decrease"))
            || function == "outer" && report.contains("the measure of `inner`")
    };
    for place in said(text, "unproved") {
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
    for said_so in said(text, "reported") {
        assert!(report.contains(said_so), "{name}: {said_so}\n{report}");
    }
    for said_so in said(text, "not reported") {
        assert!(!report.contains(said_so), "{name}: {said_so}\n{report}");
    }
    for place in said(text, "proved") {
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
                (with.status, &with.stdout, comparable(args, &with.stderr)),
                (
                    without.status,
                    &without.stdout,
                    comparable(args, &without.stderr)
                ),
                "{name}: the proofs change what `{expr}` does in {args:?}\n{lines}"
            );
        }
    }
}

/// A function of `forms.cheby`.
struct Form<'a> {
    /// The variants of the checked tree that it is said to use.
    uses: Vec<&'a str>,
    /// What is said of it: `form`, `quiet`, `inside` or `refused`.
    word: &'a str,
    name: &'a str,
    /// The lines of its body, all but the last, which is `r`.
    body: &'a str,
}

/// The items of `forms.cheby` that its forms use, and the forms.
fn forms(text: &str) -> (&str, Vec<Form<'_>>) {
    let at = text.find("\n// form: ").unwrap();
    let (shared, rest) = text.split_at(at);
    let (_, shared) = shared.split_once("\n\n").unwrap();
    let forms = rest
        .split("\n// ")
        .skip(1)
        .map(|part| {
            let (head, function) = part.split_once('\n').unwrap();
            let (word, uses) = head.split_once(": ").unwrap();
            let (name, body) = function
                .strip_prefix("fn ")
                .unwrap()
                .split_once("(n: Int) -> Int {\n")
                .unwrap();
            Form {
                uses: uses.split(", ").collect(),
                word,
                name,
                body: body.trim_end().strip_suffix("  r\n}").unwrap(),
            }
        })
        .collect();
    (shared, forms)
}

/// How a clause of the verified module `ver` uses a form.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// It calls a function of a module that is not verified.
    Calls,
    /// It calls a function of a verified module.
    CallsVerified,
    /// It has the form's own lines.
    Holds,
}

/// Puts a call of each form in the `compare` of a type of its own, which keeps
/// the law of `Compare` where it gives a value. Evaluating the law calls it the
/// other way round, so what may keep the form from giving a value keeps the
/// checks of the pair (D-3046, D-3049). `base` is what follows the name of the
/// module of the forms: whether it is verified.
fn check_forms_in_pairs(name: &str, base: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/forms.cheby");
    let text = std::fs::read_to_string(path).unwrap();
    let (shared, forms) = forms(&text);
    let forms: Vec<&Form<'_>> = forms.iter().filter(|f| f.word != "refused").collect();
    let is_quiet = |word| word == "quiet" || word == "inside" && !base.is_empty();
    let mut program = String::new();
    for Form { name, word, .. } in &forms {
        let word = if is_quiet(*word) {
            "proved"
        } else {
            "unproved"
        };
        writeln!(
            program,
            "// {word}: app::in_{name}::Kind meets std::ops::Compare"
        )
        .unwrap();
    }
    for name in [
        "build_record",
        "update_path",
        "by_each_other",
        "hashes_function",
    ] {
        writeln!(program, "// run: in_{name}::sorted(1, -1)").unwrap();
        writeln!(program, "// run: in_{name}::sorted(-1, 1)").unwrap();
    }
    program.push_str("// run: in_quiet_updates::sorted(1, -1)\n\nimport std::io\n\n");
    for Form { name, .. } in &forms {
        writeln!(program, "import app::in_{name}").unwrap();
    }
    program.push_str("\nfn main() {\n  let n = RUN\n  io::println(\"{n}\")\n}\n\nfn uses() {\n");
    for Form { name, .. } in &forms {
        writeln!(program, "  let _ = in_{name}::sorted(1, 2)").unwrap();
    }
    write!(program, "  Nil\n}}\n// module: base{base}\n{shared}").unwrap();
    for Form { name, body, .. } in &forms {
        writeln!(program, "\nfn {name}(n: Int) -> Int {{\n{body}  r\n}}").unwrap();
    }
    for Form { name, .. } in &forms {
        write!(
            program,
            "// module: in_{name} (verified)\n\
             import std::int\n\
             import std::list\n\n\
             import app::base\n\n\
             pub type Kind {{\n  Kind(Int),\n}}\n\n\
             pub fn compare(a: Kind, b: Kind) -> Order {{\n  \
               let Kind(m) = a\n  \
               let Kind(n) = b\n  \
               let _ = base::{name}(m)\n  \
               int::compare(m, n)\n}}\n\n\
             pub fn sorted(m: Int, n: Int) -> Int {{\n  \
               list::length(list::sort([Kind(m), Kind(n)]))\n}}\n"
        )
        .unwrap();
    }
    check_program(name, &program, None);
}

/// Puts each form in a clause that is true of whatever the form gives, so only
/// what may keep the form from giving a value keeps the check.
fn check_forms(name: &str, how: Use) {
    let program = forms_program(how, |form| form.word != "refused");
    check_program(name, &program, None);
}

/// The program of the forms that `pick` takes, as [`check_program`] reads it.
fn forms_program(how: Use, pick: fn(&Form<'_>) -> bool) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/forms.cheby");
    let text = std::fs::read_to_string(path).unwrap();
    let (shared, forms) = forms(&text);
    let imports: Vec<&str> = shared
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with("import "))
        .collect();
    let items: Vec<&str> = shared
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("pub ").unwrap_or(line);
            let line = line.strip_prefix("exposed ").unwrap_or(line);
            let (word, rest) = line.split_once(' ')?;
            matches!(word, "type" | "interface" | "const" | "fn").then(|| {
                rest.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
            })?
        })
        .collect();
    let mut program = String::new();
    let mut ver = String::new();
    let mut base = shared.to_owned();
    for form in forms.iter().filter(|form| pick(form)) {
        let Form { name, body, .. } = form;
        let word = if form.word == "quiet" || form.word == "inside" && how != Use::Calls {
            "proved"
        } else {
            "unproved"
        };
        writeln!(program, "// {word}: app::ver::{name} ensures #1").unwrap();
        let clause = if how == Use::Holds {
            format!("{{\n{body}  r == 0 || True\n}}")
        } else {
            writeln!(base, "\nfn {name}(n: Int) -> Int {{\n{body}  r\n}}").unwrap();
            format!("base::{name}(n) == 0 || True")
        };
        writeln!(
            ver,
            "\nfn {name}(n: Int) -> Int\n  ensures _ => {clause}\n{{\n  n\n}}"
        )
        .unwrap();
    }
    // One run of each kind of panic: a check that stays is the one that a build
    // without proofs has.
    for name in ["build_record", "update_path", "by_name", "hashes_function"] {
        writeln!(program, "// run: ver::{name}(-1)").unwrap();
    }
    program.push_str(
        "// run: ver::quiet_updates(-1)\n\nimport std::io\n\nimport app::ver\n\n\
         fn main() {\n  let n = RUN\n  io::println(\"{n}\")\n}\n",
    );
    let verified = if how == Use::CallsVerified {
        " (verified)"
    } else {
        ""
    };
    write!(program, "// module: base{verified}\n{base}").unwrap();
    program.push_str("// module: ver (verified)\n");
    if how == Use::Holds {
        program.push_str(&imports.join("\n"));
        writeln!(program, "\nimport app::base::{{{}}}", items.join(", ")).unwrap();
    } else {
        program.push_str("import app::base\n");
    }
    program.push_str(&ver);
    program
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
        // @decisions: D-3056, D-3057, D-3058, D-3070, D-3074, D-3085
        // @decisions: D-3090, D-3091, D-3092, D-3093, D-3094, D-3095, D-3098
        #[test]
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

// @decisions: D-3056, D-3057, D-3058
#[test]
fn forms_that_a_clause_calls() {
    check_forms("forms_that_a_clause_calls", Use::Calls);
}

// @decisions: D-3056, D-3057, D-3058
#[test]
fn verified_forms_that_a_clause_calls() {
    check_forms("verified_forms_that_a_clause_calls", Use::CallsVerified);
}

// @decisions: D-3056, D-3057, D-3058
#[test]
fn forms_in_a_clause() {
    check_forms("forms_in_a_clause", Use::Holds);
}

// @decisions: D-3046, D-3049, D-3056, D-3057, D-3058
#[test]
fn forms_in_a_pair() {
    check_forms_in_pairs("forms_in_a_pair", "");
}

// @decisions: D-3046, D-3049, D-3056, D-3057, D-3058
#[test]
fn verified_forms_in_a_pair() {
    check_forms_in_pairs("verified_forms_in_a_pair", " (verified)");
}

/// The forms that no clause may use, whose calls the walks need not follow.
// @decisions: D-2557, D-3058
#[test]
fn forms_that_no_clause_may_use() {
    for how in [Use::Calls, Use::Holds] {
        let program = forms_program(how, |form| form.word == "refused");
        let dir = FreshDir::create("unsound").unwrap();
        let cache = FreshDir::create("unsound-cache").unwrap();
        let main = write_program(dir.path(), &program);
        let main = main.replace("RUN", "ver::by_field(1)");
        std::fs::write(dir.path().join("src/main.cheby"), main).unwrap();
        let out = cheby(dir.path(), cache.path(), &["check"], None);
        let refused = out.stderr.matches("error[E0089]").count();
        let errors = out.stderr.matches("error[").count();
        assert_eq!((refused, errors), (4, 4), "{}", out.stderr);
    }
}

/// A form that is added to the checked tree needs a function in
/// `forms.cheby` (D-3058).
#[test]
fn every_form_is_in_a_clause() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tree = std::fs::read_to_string(root.join("../cheby_types/src/thir.rs")).unwrap();
    let text = std::fs::read_to_string(root.join("tests/forms.cheby")).unwrap();
    let (_, forms) = forms(&text);
    let used: Vec<&str> = forms.iter().flat_map(|f| f.uses.iter().copied()).collect();
    for name in ["ExprKind", "Stmt", "PatKind", "Callee"] {
        let (_, variants) = tree.split_once(&format!("pub enum {name} {{\n")).unwrap();
        let (variants, _) = variants.split_once("\n}").unwrap();
        for variant in variants.lines().filter_map(|line| {
            let line = line.strip_prefix("    ")?;
            line.starts_with(|c: char| c.is_ascii_uppercase())
                .then(|| line.split(|c: char| !c.is_alphanumeric()).next())?
        }) {
            // A call site is a string or a number that the compiler writes,
            // and an error is in no body that is checked.
            assert!(
                matches!(variant, "CallSite" | "Error") || used.contains(&variant),
                "`{name}::{variant}` is in no function of forms.cheby"
            );
        }
    }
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
    updates_of_paths
    local_recursion
    recursion_outside
    functions_in_variants
    compared_functions
    clauses_of_a_loop
    clauses_of_a_built_value
    pairs_that_loop
    computed_callees
    parts_of_lists
    clauses_of_a_recursive_call
    shows_with_effects
    equal_and_not_the_same
    functions_in_handles
    types_that_grow
    calls_that_cannot_return
    calls_in_functions
    embedded_interfaces
    aliases_of_aliases
    contracts_inside_values
}
