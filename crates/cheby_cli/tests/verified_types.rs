//! The types that `cheby verify` understands (§13.14.5, D-2352): one
//! contract over a value of each is proved with the real Z3, and one over a
//! function of std that it does not know is not.
//!
//! A machine without Z3 that cannot fetch it skips the tests, and fails them
//! under `CI` (D-2890).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// `cheby verify` in a package whose one module is `main`, or `None`
/// without Z3.
fn verify(main: &str) -> Option<RunOutput> {
    let z3 = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR"))?;
    let dir = FreshDir::create("cli-verified-types").unwrap();
    let cache = FreshDir::create("cli-verified-types-cache").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [\"app\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/main.cheby"), main).unwrap();
    let mut cmd = Command::new(CHEBY);
    cmd.args(["--color=never", "verify"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .env(CACHE_ENV, cache.path())
        .env("CHEBY_Z3", z3)
        .env_remove("CHEBY_DUMP_DIR")
        .env_remove("CHEBY_PHASES");
    Some(process::run(cmd, None, TIMEOUT).unwrap())
}

/// The start of each module here.
const IMPORTS: &str = "//! Contracts.

import std::list
import std::map
import std::option
import std::set
import std::string

";

/// A function whose contract speaks of one type, with a body that keeps it.
const TYPES: [(&str, &str); 10] = [
    (
        "Int",
        "fn next(n: Int) -> Int
  requires n >= 0
  ensures r => r > n
{
  n + 1
}
",
    ),
    (
        "Bool",
        "fn both(a: Bool, b: Bool) -> Bool
  ensures r => r == (a && b)
{
  case a {
    True => b
    False => False
  }
}
",
    ),
    (
        "a user-defined type",
        "type Shape {
  Dot,
  Line(Int),
}

fn drawn(shape: Shape) -> Shape
  ensures r => r != Dot
{
  case shape {
    Dot => Line(1)
    Line(n) => Line(n + 1)
  }
}
",
    ),
    (
        "a tuple",
        "fn signed(n: Int) -> (Int, Bool)
  ensures r => r == (n, n < 0)
{
  let negative = n < 0
  (n, negative)
}
",
    ),
    (
        "Option",
        "fn positive(n: Int) -> Option<Int>
  ensures r => option::is_some(r) == (n > 0)
{
  case n > 0 {
    True => Some(n)
    False => None
  }
}
",
    ),
    (
        "Result",
        "fn checked(n: Int) -> Result<Int, String>
  requires n > 0
  ensures r => r == Ok(n)
{
  case n > 0 {
    True => Ok(n)
    False => Err(\"small\")
  }
}
",
    ),
    (
        "List",
        "fn led(items: List<Int>) -> List<Int>
  ensures r => list::length(r) == list::length(items) + 1
{
  [0, ..items]
}
",
    ),
    (
        "Map",
        "fn named(ages: map::Map<String, Int>, name: String) -> map::Map<String, Int>
  ensures r => map::get(r, name) == Some(7)
{
  map::insert(ages, name, 7)
}
",
    ),
    (
        "Set",
        "fn with_one(seen: set::Set<Int>) -> set::Set<Int>
  ensures r => set::contains(r, 1)
{
  set::insert(seen, 1)
}
",
    ),
    (
        "String",
        "fn greeting(name: String) -> String
  ensures r => string::starts_with(r, \"hi \")
{
  \"hi \" + name
}
",
    ),
];

/// The imports that `text` uses, so that no warning about an unused one is
/// printed.
fn module(text: &str) -> String {
    let imports: String = IMPORTS
        .split_inclusive('\n')
        .filter(|line| {
            line.trim_end()
                .strip_prefix("import std::")
                .is_none_or(|module| text.contains(&format!("{module}::")))
        })
        .collect();
    format!("{imports}{text}\nfn main() {{\n  Nil\n}}\n")
}

/// Each type's contract is proved, and a body that breaks it is not.
// @decisions: D-2352
#[test]
fn a_contract_over_each_type_is_proved() {
    let breaks = [
        ("n + 1\n", "n\n"),
        ("True => b\n", "True => True\n"),
        ("Dot => Line(1)\n", "Dot => Dot\n"),
        ("(n, negative)", "(n + 1, negative)"),
        ("Some(n)", "None"),
        ("Ok(n)\n    False", "Err(\"none\")\n    False"),
        ("[0, ..items]", "items"),
        ("name, 7)\n}", "name, 8)\n}"),
        ("insert(seen, 1)", "insert(seen, 2)"),
        ("\"hi \" + name", "\"hey \" + name"),
    ];
    for ((name, text), (right, wrong)) in TYPES.into_iter().zip(breaks) {
        let Some(out) = verify(&module(text)) else {
            return;
        };
        assert_eq!(
            out.stderr.matches("error").count(),
            0,
            "{name}: {}",
            out.stderr
        );
        assert!(
            out.stdout.contains(" proved, 0 disproved, 0 not proved\n"),
            "{name}: {}",
            out.stdout
        );
        assert_eq!(out.status, Some(0), "{name}");
        assert_eq!(text.matches(right).count(), 1, "{name}: {right}");
        let broken = verify(&module(&text.replace(right, wrong))).unwrap();
        assert!(
            broken.stderr.contains("error[E009"),
            "{name}: {}",
            broken.stderr
        );
        assert_eq!(broken.status, Some(1), "{name}");
    }
}

/// What a function of std without a model gives is unknown, and its
/// contract still holds and is still an obligation of the caller.
// @decisions: D-2352
#[test]
fn another_std_function_is_unknown_and_keeps_its_contract() {
    let text = "fn cube(n: Int) -> Int
  ensures r => r == n * n * n
{
  int::pow(n, 3)
}

fn rows(items: List<Int>, width: Int) -> List<List<Int>> {
  list::chunks(items, width)
}
";
    let main = format!(
        "//! Contracts.\n\nimport std::int\nimport std::list\n\n{text}\nfn main() {{\n  Nil\n}}\n"
    );
    let Some(out) = verify(&main) else {
        return;
    };
    assert_eq!(out.status, Some(1), "{}", out.stdout);
    // The value is unknown, so nothing disproves the clause.
    assert!(out.stderr.contains("error[E0091]: "), "{}", out.stderr);
    // `rows` may pass a width of 0, against the clause of `chunks`.
    assert!(
        out.stderr
            .contains("error[E0090]: a precondition of `chunks` may fail"),
        "{}",
        out.stderr
    );
    assert_eq!(out.stderr.matches("error[").count(), 2, "{}", out.stderr);
}
