//! What a proof is worth (§13.14.2): a contract that cannot hold is an error,
//! since everything would follow from it (D-2671), and `cheby verify --mutate`
//! finds a contract that also holds of a changed body (D-2672).
//!
//! The tests need the real Z3, as those of `verify.rs` do.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process;
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// A package `app` whose one verified module is `app`, and its cache.
struct Package {
    dir: FreshDir,
    cache: FreshDir,
    z3: String,
}

/// What a run of `cheby verify` gave.
struct Run {
    status: Option<i32>,
    stdout: String,
    stderr: String,
    /// The places in `cheby.proofs`.
    lines: Vec<String>,
}

impl Run {
    fn errors(&self, code: &str) -> usize {
        self.stderr.matches(&format!("error[{code}]: ")).count()
    }

    #[track_caller]
    fn says(&self, what: &str) {
        let all = format!("{}\n{}", self.stderr, self.stdout);
        assert!(all.contains(what), "not said: {what}\n{all}");
    }

    fn has(&self, place: &str) -> bool {
        self.lines.iter().any(|line| line == place)
    }
}

impl Package {
    /// The package of `files`, or `None` without Z3.
    fn new(files: &[(&str, &str)]) -> Option<Self> {
        let z3 = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR"))?;
        let dir = FreshDir::create("weak-contracts").unwrap();
        let cache = FreshDir::create("weak-contracts-cache").unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let manifest = "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [\"app\"]\n";
        std::fs::write(dir.path().join("cheby.toml"), manifest).unwrap();
        for (name, text) in files {
            std::fs::write(src.join(name), text).unwrap();
        }
        Some(Self { dir, cache, z3 })
    }

    fn proofs(&self) -> std::path::PathBuf {
        self.dir.path().join("cheby.proofs")
    }

    fn verify(&self, args: &[&str]) -> Run {
        let mut cmd = Command::new(CHEBY);
        process::clear_inherited(&mut cmd);
        cmd.args(["--color=never", "verify"])
            .args(args)
            .current_dir(self.dir.path())
            .env(CACHE_ENV, self.cache.path())
            .env("CHEBY_Z3", &self.z3);
        let out = process::run(cmd, None, TIMEOUT).unwrap();
        let lines = std::fs::read_to_string(self.proofs()).unwrap_or_default();
        Run {
            status: out.status,
            stdout: out.stdout,
            stderr: out.stderr,
            lines: lines
                .lines()
                .filter_map(|line| line.rsplit_once(' ').map(|(place, _)| place.to_owned()))
                .collect(),
        }
    }
}

/// `cheby verify` with `args` of the package whose only module is `main`.
fn verify(main: &str, args: &[&str]) -> Option<Run> {
    Some(Package::new(&[("main.cheby", main)])?.verify(args))
}

/// Clauses that contradict each other or the refined alias of a parameter are
/// an error whether anything calls the function or not, and also when they are
/// written as `False`. Nothing of the body is said or proved, and the other
/// functions keep their lines.
// @decisions: D-2671, D-3060
#[test]
fn clauses_that_cannot_hold_prove_nothing() {
    let Some(run) = verify(
        "//! Contracts that nothing meets.

type Positive = Int where n => n > 0

fn clauses(n: Positive) -> Int
  requires n < 0
  ensures r => r == 7
{
  n / 0
}

fn uncalled() -> Int
  requires False
{
  panic
}

fn holds(n: Positive) -> Int
  requires n < 5
  ensures r => r > 1
{
  n + 1
}

fn main() {
  let _ = clauses
  let _ = holds(1)
}
",
        &[],
    ) else {
        return;
    };
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    run.says(
        "error[E0093]: the `requires` clauses and the refined parameters of `clauses` cannot all \
         hold",
    );
    run.says("error[E0093]: the `requires` clauses of `uncalled` cannot all hold");
    assert_eq!(run.errors("E0093"), 2, "{}", run.stderr);
    assert!(!run.stderr.contains("divide"), "{}", run.stderr);
    assert!(run.has("app::holds ensures #1"), "{:?}", run.lines);
    let of = |name: &str| run.lines.iter().any(|line| line.contains(name));
    assert!(!of("clauses ") && !of("uncalled "), "{:?}", run.lines);
}

/// A local function has the error where a run gets to it. In code that no run
/// reaches every clause is impossible, and no contract is to blame. The rest of
/// the enclosing function is still judged, without a line.
// @decisions: D-3060
#[test]
fn a_local_function_has_the_error_where_a_run_gets_to_it() {
    let Some(run) = verify(
        "//! Local functions.

fn outer(n: Int) -> Int
  requires n > 0
  ensures r => r > 0
{
  let share = 10 / (n - 1)

  fn inner(m: Int) -> Int
    requires m > n && m < 0
    ensures r => r == 7
  {
    m / 0
  }

  let _ = inner(1)
  share
}

fn unreached(n: Int) -> Int
  ensures r => r >= 0
{
  case {
    n >= 0 => n
    n >= 5 => {
      fn inner(m: Int) -> Int
        requires m > 0
        ensures r => r > 0
      {
        m
      }

      inner(1)
    }
    _ => 0
  }
}

fn main() {
  let _ = outer(3) + unreached(2)
}
",
        &[],
    ) else {
        return;
    };
    assert_eq!(run.errors("E0093"), 1, "{}", run.stderr);
    run.says("error[E0093]: the `requires` clauses of `inner` cannot all hold");
    run.says("it fails with n = 1");
    assert_eq!(
        run.stderr.matches("may divide by zero").count(),
        1,
        "{}",
        run.stderr
    );
    let of = |name: &str| run.lines.iter().any(|line| line.contains(name));
    assert!(!of("::outer "), "{:?}", run.lines);
    assert!(of("::unreached ensures"), "{:?}", run.lines);
}

/// An invariant and a refined alias that no value meets have the error, once
/// each. A function that takes such a value has none, and no line either. One
/// that takes a list of them does, since the empty list is one.
// @decisions: D-3062
#[test]
fn a_type_without_values_has_the_error_itself() {
    let Some(run) = verify(
        "//! Types that nothing is of.

import std::list

type Odd {
  half: Int,
}
  invariant o => o.half * 2 == 7

type Empty = Int where n => n > 1 && n < 1

type Nested = Empty where n => n > 0

fn of_type(o: Odd) -> Int
  ensures r => r == 7
{
  o.half
}

fn of_alias(e: Empty) -> Int
  ensures r => r == 7
{
  e
}

fn of_list(items: List<Odd>) -> Int
  ensures r => r >= 0
{
  list::length(items)
}

fn main() {
  let _ = of_type
  let _ = of_alias
  let _ = fn(n: Nested) { n }
  let _ = of_list([])
}
",
        &[],
    ) else {
        return;
    };
    assert_eq!(run.status, Some(1));
    run.says("error[E0093]: no value of `Odd` can meet its invariant");
    run.says("error[E0093]: no value can meet the condition of `Empty`");
    assert_eq!(run.errors("E0093"), 2, "{}", run.stderr);
    let of = |name: &str| run.lines.iter().any(|line| line.contains(name));
    assert!(!of("of_type") && !of("of_alias"), "{:?}", run.lines);
    assert!(run.has("app::of_list ensures #1"), "{:?}", run.lines);
}

/// The clauses of an interface have the error, once, and no pair that uses them
/// is proved.
// @decisions: D-3063
#[test]
fn the_clauses_of_an_interface_have_the_error() {
    let shape = |clause: &str| {
        format!(
            "//! An interface.

interface Shape {{
  fn scaled(value: Self, by: Int) -> Int
    requires {clause}
    ensures r => r >= 0
}}

type Square {{
  Square(Int),
}}

fn scaled(value: Square, by: Int) -> Int {{
  let Square(_) = value
  by
}}

fn count<T: Shape>(value: T) -> Int {{
  let _ = value
  1
}}

fn main() {{
  let _ = count(Square(1))
}}
"
        )
    };
    let Some(run) = verify(&shape("by > 0 && by < 0"), &[]) else {
        return;
    };
    assert_eq!(run.status, Some(1));
    run.says("error[E0093]: the `requires` clauses of `scaled` cannot all hold");
    assert_eq!(run.errors("E0093"), 1, "{}", run.stderr);
    assert!(
        !run.lines.iter().any(|l| l.contains("meets")),
        "{:?}",
        run.lines
    );
    let run = verify(&shape("by > 0"), &[]).unwrap();
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    assert!(run.has("app::Square meets app::Shape"), "{:?}", run.lines);
}

const OTHER: &str = "//! Not verified: its contracts are assumed.

/// A value that nothing is.
pub type Bad {
  n: Int,
}
  invariant b => b.n > 0 && b.n < 0

/// Never returns.
pub fn bad(n: Int) -> Bad {
  Bad { n: n }
}

/// Promises too much.
pub interface Broken {
  fn broken(value: Self) -> Int
    ensures r => r > 0
    ensures r => r < 0
}

/// Two promises that no number keeps.
pub fn both(n: Int) -> Int
  ensures r => r > n
  ensures r => r < n
{
  n
}

/// The next number.
pub fn next(n: Int) -> Int
  ensures r => r > n
{
  n + 1
}

/// Returns when `n` is above zero.
pub fn above_zero(n: Int) -> Int
  ensures _ => n > 0
{
  assert n > 0
  n
}
";

/// Everything after a call would follow from a promise that nothing proves and
/// nothing can keep, so the call has the error. A promise that only some
/// arguments allow is none where the arguments may be those, and where they
/// cannot be, the call is what is wrong and not the contract.
// @decisions: D-3064, D-3095
#[test]
fn an_assumed_promise_that_cannot_hold_has_the_error_at_the_call() {
    let main = "//! Calls of what nothing proves.

import app::other::{Broken}
import app::other

fn seven(n: Int) -> Int
  ensures r => r == 7
{
  other::both(n)
}

fn more(n: Int) -> Int
  ensures r => r > n
{
  other::next(n)
}

fn guarded(n: Int) -> Int
  ensures _ => n > 0
{
  other::above_zero(n)
}

fn never(n: Int) -> Int
  requires n < 0
  ensures r => r == 7
{
  other::above_zero(n)
}

fn no_value(n: Int) -> Int
  ensures r => r == 7
{
  let _ = other::bad(n)
  n
}

fn through_a_bound<T: Broken>(value: T) -> Int
  ensures r => r == 7
{
  let n = Broken::broken(value)
  n
}

fn main() {
  let _ = seven(1) + more(1) + guarded(1) + never(-1) + no_value(1)
}
";
    let Some(package) = Package::new(&[("main.cheby", main), ("other.cheby", OTHER)]) else {
        return;
    };
    let run = package.verify(&[]);
    assert_eq!(run.status, Some(1));
    run.says("error[E0093]: what `both` promises cannot hold here");
    run.says("error[E0091]: the call of `above_zero` cannot return here");
    run.says("error[E0093]: what `bad` promises cannot hold here");
    run.says("error[E0093]: what `broken` promises cannot hold here");
    assert_eq!(run.errors("E0093"), 3, "{}", run.stderr);
    assert!(run.has("app::more ensures #1"), "{:?}", run.lines);
    assert!(run.has("app::guarded ensures #1"), "{:?}", run.lines);
    let of = |name: &str| run.lines.iter().any(|line| line.contains(name));
    for name in ["::seven ", "::never ", "::no_value ", "::through_a_bound "] {
        assert!(!of(name), "{name}: {:?}", run.lines);
    }
}

/// A contract that the solver cannot decide is no error, keeps its lines, and
/// the report names the function. One that only a promise makes impossible
/// which is not proved has no error of its own: the promise has.
// @decisions: D-3061
#[test]
fn only_a_contract_that_is_shown_to_be_impossible_is_an_error() {
    let other = "//! Not verified.

/// Promises what the solver cannot judge.
pub fn cubes(a: Int, b: Int, c: Int) -> Int
  ensures r => r >= a && a > 1 && b > 1 && c > 1 && a * a * a + b * b * b == c * c * c
{
  a + b + c
}
";
    let main = "//! A question that takes too long, and a promise that is wrong.

import app::other

fn cubes(a: Int, b: Int, c: Int) -> Int
  requires a > 0 && b > 0 && c > 0
  requires a * a * a + b * b * b == c * c * c
  ensures r => r > 0
{
  a
}

fn wrong(n: Int) -> Int
  ensures r => r > n
{
  n
}

fn leaning(n: Int) -> Int
  requires wrong(n) <= n
  ensures r => r == 7
{
  n
}

type Cubes {
  a: Int,
  b: Int,
}
  invariant c => c.a > 0 && c.b > 0 && c.a * c.a * c.a + c.b * c.b * c.b == 1_000_000_007

fn assumed(a: Int, b: Int, c: Int) -> Int
  ensures r => r >= a
{
  other::cubes(a, b, c)
}

fn main() {
  let _ = cubes
  let _ = leaning
  let _ = fn(c: Cubes) { c.a }
  let _ = assumed
}
";
    let Some(package) = Package::new(&[("main.cheby", main), ("other.cheby", other)]) else {
        return;
    };
    let run = package.verify(&[]);
    assert_eq!(run.status, Some(1));
    run.says("\nnot known whether the contracts of `app::Cubes`, `app::cubes`, `app::other::cubes` can hold\n");
    assert!(run.has("app::cubes ensures #1"), "{:?}", run.lines);
    run.says("error[E0090]: a postcondition of `wrong` may fail");
    assert_eq!(run.errors("E0093"), 0, "{}", run.stderr);
    let of = |name: &str| run.lines.iter().any(|line| line.contains(name));
    assert!(!of("::leaning "), "{:?}", run.lines);
}

/// The larger of two numbers, with `ensures` for its contract.
fn larger(ensures: &str) -> String {
    format!(
        "//! The larger of two numbers.

fn larger(a: Int, b: Int) -> Int
{ensures}{{
  case a > b {{
    True => a
    False => b
  }}
}}

fn main() {{
  let _ = larger(1, 2)
}}
"
    )
}

/// A planted weak contract: that the result is no smaller than both numbers
/// holds of larger ones too. The report has the place, the change and the
/// values, and the run fails and writes nothing. The contract that says all
/// finds every change, but for the ones that change nothing.
// @decisions: D-2672, D-3065, D-3066
#[test]
fn a_planted_weak_contract_is_found() {
    let weak = "  ensures r => r >= a && r >= b\n";
    let main = larger(weak);
    let Some(package) = Package::new(&[("main.cheby", main.as_str())]) else {
        return;
    };
    let run = package.verify(&["--mutate"]);
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    run.says(
        "error[E0094]: `app::larger` is still proved with a change of its body
 --> src/main.cheby:7:13
  |
7 |     True => a
  |             ^ the result is `a + 1`
  |
  = note: - True => a
          + True => a + 1
  = note: the changed body gives another result with a = ",
    );
    run.says("= help: say in the `ensures` clauses of `larger` what the change breaks");
    assert_eq!(run.errors("E0094"), 2, "{}", run.stderr);
    run.says("verify `app` at the first level: 1 proved, 0 disproved, 0 not proved\n");
    run.says(
        "mutate `app`: 5 changes in 1 function: 2 not proved, 2 still proved, 1 the same \
         function\n",
    );
    assert!(!package.proofs().exists(), "it writes a proof file");

    let whole = "  ensures r => r >= a && r >= b\n  ensures r => r == a || r == b\n";
    let run = verify(&larger(whole), &["--mutate"]).unwrap();
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    run.says("5 changes in 1 function: 4 not proved, 0 still proved, 1 the same function\n");
}

/// A place for each kind of change, in functions that promise nothing.
const SAYS_NOTHING: &str = "//! Contracts that say nothing.

import std::io
import std::list
import std::string

type Light {
  Red,
  Green,
}

fn number(n: Int, m: Int) -> Int
  ensures _ => True
{
  case n {
    3 => sum(n, m)
    _ => n * 2 - m
  }
}

fn sum(n: Int, m: Int) -> Int
  ensures _ => True
{
  n + m * 2
}

fn truth(a: Bool, b: Bool) -> Bool
  ensures _ => True
{
  !a && b
}

fn light(n: Int) -> Light
  ensures _ => True
{
  case {
    n >= 0 => Red
    _ => Green
  }
}

fn found(items: List<Int>) -> Option<Int>
  ensures _ => True
{
  list::first(items)
}

fn one_of(n: Int) -> List<Int>
  ensures _ => True
{
  [n]
}

fn text(s: String) -> String
  ensures _ => True
{
  string::trim(s)
}

fn tell(first: String, second: String) {
  io::println(first)
  io::println(second)
}

fn told(first: String, second: String) -> Nil
  ensures _ => True
{
  tell(first, second)
}

fn half(x: Float) -> Float
  ensures _ => True
{
  x * 0.5
}

fn main() {
  let _ = number(1, 2)
  let _ = truth(True, False)
  let _ = light(1)
  let _ = found(one_of(1))
  let _ = text(\"\")
  let _ = half(1.0)
  told(\"a\", \"b\")
}
";

/// Each kind of change, and that every changed body is one of the language: a
/// change that does not type-check would be found by no proof.
// @decisions: D-3065
#[test]
fn every_kind_of_change_is_made() {
    let Some(run) = verify(SAYS_NOTHING, &["--mutate"]) else {
        return;
    };
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    for label in [
        "`3` becomes `4`",
        "`n` and `m` swap",
        "`first` and `second` swap",
        "the result is `sum(n, m) + 1`",
        "`2` becomes `3`",
        "`*` becomes `+`",
        "`-` becomes `+`",
        "`+` becomes `-`",
        "the `!` goes",
        "`&&` becomes `||`",
        "`>=` becomes `>`",
        "`>=` becomes `<`",
        "this and the next arm swap their values",
        "`Red` becomes `Green`",
        "`list::first(items)` becomes `None`",
        "`[n]` becomes `[]`",
        "`string::trim(s)` becomes `\"\"`",
        "`0.5` becomes `1.5`",
    ] {
        run.says(label);
    }
    assert_eq!(
        run.stdout.matches(" 0 not proved, ").count(),
        1,
        "{}",
        run.stdout
    );
    let again = verify("//! Empty.\n\nfn main() {\n}\n", &["--mutate"]).unwrap();
    again.says("mutate `app`: 0 changes in 0 functions: 0 not proved, 0 still proved, 0 the same");
    assert_eq!(again.status, Some(0));
}

/// Functions that promise nothing are named, and change nothing of the exit
/// status. What a contract calls is a part of it.
// @decisions: D-3067
#[test]
fn a_function_that_promises_nothing_is_named() {
    let Some(run) = verify(
        "//! Functions without `ensures`.

fn plain(n: Int) -> Int {
  n + 1
}

fn twice(n: Int) -> Int {
  n * 2
}

fn doubled(n: Int) -> Int
  ensures r => r == twice(n)
{
  n + n
}

fn main() {
  let _ = plain(1) + doubled(2)
}
",
        &["--mutate"],
    ) else {
        return;
    };
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    run.says("\nnot changed, since no contract promises anything of the result: `app::plain`\n");
}

/// Without a measure, a body that never returns is proved too, and the report
/// says so. With one, the change breaks the measure.
// @decisions: D-3067
#[test]
fn a_recursion_that_a_change_makes_endless_is_told_from_a_weak_contract() {
    let down = |measure: &str| {
        format!(
            "//! A recursion.

fn down(n: Int) -> Int
  requires n >= 0
  ensures r => r == 0
{measure}{{
  case n {{
    0 => 0
    _ => down(n - 1)
  }}
}}

fn main() {{
  let _ = down(3)
}}
"
        )
    };
    let Some(run) = verify(&down(""), &["--mutate"]) else {
        return;
    };
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    run.says("+ _ => down(n + 1)");
    run.says(
        "it gives the same results where it ends: `down` has no `decreases` clause, so a body whose recursion never ends is proved too",
    );
    run.says("= help: give `down` a `decreases` clause");
    let run = verify(&down("  decreases n\n"), &["--mutate"]).unwrap();
    assert!(!run.stderr.contains("down(n + 1)"), "{}", run.stderr);

    // So does a local function.
    let run = verify(
        "//! A local recursion.

fn zero(n: Int) -> Int
  requires n >= 0
  ensures r => r == 0
{
  fn step(m: Int) -> Int
    requires m >= 0
    ensures r => r == 0
  {
    case m {
      0 => 0
      _ => step(m - 1)
    }
  }

  step(n)
}

fn main() {
  let _ = zero(3)
}
",
        &["--mutate"],
    )
    .unwrap();
    run.says("+ _ => step(m + 1)");
    run.says("= help: give `step` a `decreases` clause");
}

/// A function gets at most 64 changes, spread over its body, and the report
/// says how many were not tried. Two runs report the same.
// @decisions: D-3068
#[test]
fn a_long_body_gets_a_part_of_its_changes() {
    let sum = vec!["n"; 40].join(" + ");
    let main = format!(
        "//! A long sum.

fn long(n: Int) -> Int
  ensures _ => True
{{
  {sum}
}}

fn main() {{
  let _ = long(1)
}}
"
    );
    let Some(run) = verify(&main, &["--mutate"]) else {
        return;
    };
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    assert_eq!(run.errors("E0094"), 40, "{}", run.stdout);
    let sum = vec!["n * 2"; 40].join(" + ");
    let main = main.replace(&vec!["n"; 40].join(" + "), &sum);
    let run = verify(&main, &["--mutate"]).unwrap();
    run.says("mutate `app`: 64 changes in 1 function: ");
    run.says(
        "\nnot tried: 56 more changes of `app::long`, past the limit of 64 for one function\n",
    );
    let again = verify(&main, &["--mutate"]).unwrap();
    assert_eq!((run.stderr, run.stdout), (again.stderr, again.stdout));
}

/// The entries of the cache in `dir`.
fn entries(dir: &Path, out: &mut BTreeSet<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            entries(&path, out);
        } else {
            out.insert(path);
        }
    }
}

/// No answer about a changed body is kept, and with `--check` the proof file is
/// compared too.
// @decisions: D-3069
#[test]
fn nothing_of_a_changed_body_is_kept() {
    let main = larger("  ensures r => r >= a && r >= b\n");
    let Some(package) = Package::new(&[("main.cheby", main.as_str())]) else {
        return;
    };
    let run = package.verify(&["--check", "--mutate"]);
    assert_eq!(run.status, Some(1));
    run.says("`cheby.proofs`");
    run.says("error[E0094]: ");
    assert!(!package.proofs().exists());

    assert_eq!(package.verify(&[]).status, Some(0));
    let file = std::fs::read_to_string(package.proofs()).unwrap();
    let answers = |package: &Package| {
        let mut found = BTreeSet::new();
        entries(package.cache.path(), &mut found);
        found
    };
    let before = answers(&package);
    let run = package.verify(&["--mutate"]);
    assert_eq!(run.errors("E0094"), 2, "{}", run.stderr);
    assert_eq!(before, answers(&package));
    assert_eq!(std::fs::read_to_string(package.proofs()).unwrap(), file);
}

/// The function of a type that meets an interface is changed too, and the
/// interface is what says too little.
// @decisions: D-3067
#[test]
fn the_function_of_a_pair_is_changed() {
    let Some(run) = verify(
        "//! A pair.

interface Sized {
  fn size(value: Self) -> Int
    ensures n => n >= 0
}

type Box {
  Box(Int),
}

fn size(value: Box) -> Int {
  let Box(n) = value
  case {
    n < 0 => 0
    _ => n
  }
}

fn total<T: Sized>(value: T) -> Int {
  Sized::size(value)
}

fn main() {
  let _ = total(Box(1))
}
",
        &["--mutate"],
    ) else {
        return;
    };
    assert_eq!(run.status, Some(1), "{}", run.stderr);
    run.says("error[E0094]: `app::size` is still proved with a change of its body");
    run.says("+ n < 0 => 1");
    run.says("= help: say in the contract of `app::Sized` what the change breaks");
}
