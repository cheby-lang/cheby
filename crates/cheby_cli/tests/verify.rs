//! `cheby verify` end to end (D-2571, D-2708, D-2709, D-2841): the tool
//! errors of `[verify]` and of the command line, a compile error, a run with
//! nothing to prove, and, with a script in place of Z3 through `CHEBY_Z3`,
//! the solver's check. The fetch itself is `src/verify/solver.rs`'s tests.
//!
//! The proofs need the real Z3: `CHEBY_Z3` when the test run has it, or the
//! pinned Z3 that `cheby verify` fetches once into a cache under the target
//! directory. A test that cannot get it says so and passes, since a machine
//! without the network cannot fetch it; under `CI`, where nobody reads that
//! line, it fails instead (D-2890).
//!
//! Every test gets a fresh `CHEBY_CACHE` of its own (D-1128).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

const MAIN: &str = "//! A package to verify.

import std::io

import app::billing

fn main() {
  let doubled = billing::double(2)
  io::println(\"{doubled}\")
}
";

const BILLING: &str = "//! Prices.

/// Twice `n`.
pub fn double(n: Int) -> Int {
  n * 2
}
";

/// A package `app` with `src/main.cheby` and `src/billing.cheby`, and a
/// build cache.
struct Package {
    dir: FreshDir,
    cache: FreshDir,
}

impl Package {
    /// The package with `table` after its name and version, and
    /// `billing` as `src/billing.cheby`.
    fn new(table: &str, billing: &str) -> Self {
        let package = Self {
            dir: FreshDir::create("cli-verify").unwrap(),
            cache: FreshDir::create("cli-verify-cache").unwrap(),
        };
        let root = package.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("cheby.toml"),
            format!("name = \"app\"\nversion = \"0.1.0\"\n{table}"),
        )
        .unwrap();
        std::fs::write(root.join("src/main.cheby"), MAIN).unwrap();
        std::fs::write(root.join("src/billing.cheby"), billing).unwrap();
        package
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `cheby verify` with `args` and the variables `env`.
    fn verify(&self, args: &[&str], env: &[(&str, &str)]) -> RunOutput {
        self.cheby(&[&["verify"], args].concat(), env, None)
    }

    /// `cheby` with `args`, the variables `env` and this input.
    fn cheby(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&[u8]>) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(self.path())
            .env("NO_COLOR", "1")
            .env(CACHE_ENV, self.cache.path())
            .env_remove("CHEBY_Z3")
            .env_remove("CHEBY_RELEASES_URL")
            .env_remove("CHEBY_DUMP_DIR")
            .env_remove("CHEBY_PHASES");
        for (key, value) in env {
            cmd.env(key, value);
        }
        process::run(cmd, stdin, TIMEOUT).unwrap()
    }

    /// The text of the file `path` of the package.
    fn text(&self, path: &str) -> String {
        std::fs::read_to_string(self.path().join(path)).unwrap()
    }

    /// Replaces `from`, which must be there, with `to` in the file `path`.
    #[cfg(unix)]
    fn edit(&self, path: &str, from: &str, to: &str) {
        let text = self.text(path);
        assert!(text.contains(from), "{text}");
        std::fs::write(self.path().join(path), text.replacen(from, to, 1)).unwrap();
    }
}

/// The tool error of `out`, which must have failed with status 1 and
/// printed nothing on standard output.
fn failed(out: &RunOutput) -> &str {
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    &out.stderr
}

#[test]
fn without_a_verify_table_it_is_a_tool_error_that_names_the_table() {
    let package = Package::new("", BILLING);
    let out = package.verify(&[], &[]);
    assert_eq!(
        failed(&out),
        "error: `cheby verify` needs a `[verify]` table in `cheby.toml` that names the \
         modules to prove, such as `modules = [\"app::billing\"]`\n"
    );
}

#[test]
fn with_no_module_to_prove_it_exits_with_0() {
    let package = Package::new("\n[verify]\nmodules = []\n", BILLING);
    let out = package.verify(&[], &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("", ""));
    // Nothing was fetched.
    assert!(!package.cache.path().join("v1/solver").exists());
}

#[test]
fn paths_name_modules_of_the_package_that_verify() {
    let package = Package::new("\n[verify]\nmodules = [\"app::billing\"]\n", BILLING);
    for (args, message) in [
        (&["app::"][..], "error: `app::` is not a module path\n"),
        (
            &["app::tax"][..],
            "error: there is no module `app::tax` in this package\n",
        ),
        (
            &["app::billing", "app"][..],
            "error: module `app` is not verified: `[verify]` leaves it out of `modules`\n",
        ),
    ] {
        let out = package.verify(args, &[]);
        assert_eq!(failed(&out), message, "{args:?}");
    }
    let package = Package::new("\n[verify]\nmodules = [\"app::tax\"]\n", BILLING);
    let out = package.verify(&[], &[]);
    assert_eq!(
        failed(&out),
        "error: there is no module `app::tax` in this package, which `[verify]` names in \
         `modules`\n"
    );
}

#[test]
fn a_manifest_error_or_a_compile_error_fails_with_its_diagnostic() {
    let package = Package::new("\n[verify]\nmodules = \"app::billing\"\n", BILLING);
    let out = package.verify(&[], &[]);
    let stderr = failed(&out);
    assert!(
        stderr.starts_with("error[E0036]: ") && stderr.contains("modules"),
        "{stderr}"
    );
    let broken = BILLING.replace("n * 2", "n * \"2\"");
    let package = Package::new("\n[verify]\nmodules = []\n", &broken);
    let out = package.verify(&[], &[]);
    assert!(failed(&out).starts_with("error[E"), "{}", out.stderr);
}

/// Without `CHEBY_Z3`, the solver comes from the mirror under
/// `CHEBY_RELEASES_URL`: an empty directory there fails, at the sum that
/// this `cheby` may not hold yet or at the download, and keeps nothing.
#[test]
fn a_solver_that_cannot_be_fetched_is_a_tool_error() {
    let package = Package::new("\n[verify]\nmodules = [\"app::billing\"]\n", BILLING);
    let mirror = FreshDir::create("cli-verify-mirror").unwrap();
    let url = format!("file://{}", mirror.path().display());
    let out = package.verify(&[], &[("CHEBY_RELEASES_URL", &url)]);
    let stderr = failed(&out);
    assert!(
        stderr.contains("holds no sum of Z3")
            || stderr.contains("cannot download")
            || stderr.contains("no mirror for the platform"),
        "{stderr}"
    );
    let solver = package.cache.path().join("v1/solver");
    let kept = std::fs::read_dir(&solver).map_or(0, Iterator::count);
    assert_eq!(kept, 0, "{}", solver.display());
}

/// The version that `cheby` pins, read from its source.
#[cfg(unix)]
fn pinned_version() -> String {
    include_str!("../src/verify/solver.rs")
        .lines()
        .find_map(|line| line.strip_prefix("pub(crate) const Z3_VERSION: &str = \""))
        .and_then(|rest| rest.strip_suffix("\";"))
        .unwrap()
        .to_owned()
}

/// A script at `path` that answers the fixed query as Z3 `version` does.
#[cfg(unix)]
fn fake_z3(path: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(
        path,
        format!("#!/bin/sh\ncat > /dev/null\nprintf '(:version \"%s\")\\nunsat\\n' '{version}'\n"),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A solver named by `CHEBY_Z3` is checked and then proves, and
/// `--mutate` waits for a later package (D-2707, D-2842).
// @decisions: D-2707, D-2842
#[cfg(unix)]
#[test]
fn a_named_solver_is_checked_and_proves() {
    let package = Package::new(
        "\n[verify]\nmodules = [\"app::billing\", \"app\"]\n",
        BILLING,
    );
    let tools = FreshDir::create("cli-verify-z3").unwrap();
    let z3 = tools.path().join("z3");
    let version = pinned_version();
    fake_z3(&z3, &version);
    let z3_text = z3.display().to_string();
    let env = [("CHEBY_Z3", z3_text.as_str())];
    // Neither module has an obligation at the first level, so nothing
    // reaches the script past its check.
    let out = package.verify(&[], &env);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        (
            "verify `app::billing` and `app` at the first level: 0 proved, 0 disproved, 0 not proved\n",
            ""
        )
    );
    // Nothing is proved, so there is no file to write or to miss.
    let out = package.verify(&["--check"], &env);
    assert_eq!((out.status, out.stderr.as_str()), (Some(0), ""));
    assert!(!package.path().join("cheby.proofs").exists());
    let out = package.verify(&["--mutate", "app"], &env);
    assert_eq!(
        failed(&out),
        "error: cannot plant faults in `app`: `--mutate` comes later in M6 (D-2842)\n"
    );
    fake_z3(&z3, "4.8.17");
    let out = package.verify(&[], &env);
    let stderr = failed(&out);
    assert!(
        stderr.starts_with(&format!(
            "error: the solver `{z3_text}` is Z3 4.8.17, but this `cheby` proves with Z3 \
             {version}\n"
        )),
        "{stderr}"
    );
    assert!(stderr.contains("help: set CHEBY_Z3"), "{stderr}");
    let out = package.verify(&[], &[("CHEBY_Z3", "z3")]);
    assert_eq!(
        failed(&out),
        "error: CHEBY_Z3 must be an absolute path, not `z3`\n"
    );
}

/// The pinned Z3, or `None` where there is none.
fn real_z3() -> Option<String> {
    cheby_test_support::z3::real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR"))
}

/// A package `app` whose modules are `files`, each a path under `src/` and
/// its text, with `table` after its name and version.
fn package(table: &str, files: &[(&str, &str)]) -> Package {
    let package = Package::new(table, BILLING);
    for (path, text) in files {
        std::fs::write(package.path().join("src").join(path), text).unwrap();
    }
    package
}

/// `cheby verify` of `package` with the real Z3: its status, standard
/// output and standard error, or `None` without Z3.
fn prove(package: &Package) -> Option<(Option<i32>, String, String)> {
    let z3 = real_z3()?;
    let out = package.verify(&[], &[("CHEBY_Z3", &z3)]);
    Some((out.status, out.stdout, out.stderr))
}

const VERIFIED: &str = "\n[verify]\nmodules = [\"app\"]\n";

/// The examples of §13.14, §4.2.2 and §4.3.5 verify: Ackermann's function
/// with its measure, `clamp` and the invariant of `Limit` (D-2345,
/// D-2543, D-2849).
// @decisions: D-2345, D-2351, D-2543, D-2844, D-2849
#[test]
fn the_examples_of_the_chapter_verify() {
    let main = "//! The examples of §13.14, §4.2.2 and §4.3.5.

/// A time limit in whole seconds, never negative.
pub type Limit {
  Limit(Int),
}
  invariant Limit(seconds) => seconds >= 0

fn ackermann(m: Int, n: Int) -> Int
  requires m >= 0 && n >= 0
  ensures result => result > 0
  decreases (m, n)
{
  case {
    m == 0 => n + 1
    n == 0 => ackermann(m - 1, 1)
    _ => ackermann(m - 1, ackermann(m, n - 1))
  }
}

pub fn clamp(value: Int, low: Int, high: Int) -> Int
  requires low <= high
  ensures clamped => low <= clamped && clamped <= high
{
  case {
    value < low => low
    value > high => high
    _ => value
  }
}

fn extend(limit: Limit, by: Int) -> Limit
  requires by >= 0
{
  let Limit(seconds) = limit
  Limit(seconds + by)
}

fn main() {
  let _ = ackermann(2, 3)
  let _ = clamp(5, 0, 10)
  let _ = extend(Limit(1), 2)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        "verify `app` at the first level: 16 proved, 0 disproved, 0 not proved\n\
         wrote `cheby.proofs`\n"
    );
    assert_eq!(status, Some(0));
}

/// `next_port` of §4.4.3 is disproved: `port + 1` is no `Port` when `port`
/// is the largest one, and the report gives that value and a test that
/// fails the same way (D-2354, D-2547, D-2850).
// @decisions: D-2354, D-2547, D-2841, D-2850
#[test]
fn a_wrong_function_is_disproved_with_its_counterexample() {
    let main = "//! The example of §4.4.3.

/// A port that a server can listen on.
pub type Port = Int where p => p > 0 && p < 65_536

/// The port after `port`.
pub fn next_port(port: Port) -> Port {
  port + 1
}

fn main() {
  let _ = next_port(80)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(
        stderr,
        "error[E0090]: a postcondition of `next_port` may fail: `Port` (`p => p > 0 && p < 65_536`)
 --> src/main.cheby:7:33
  |
7 | pub fn next_port(port: Port) -> Port {
  |                                 ^^^^ the result may not meet this type
  |
  = note: it fails with port = 65_535

"
    );
    assert_eq!(
        stdout,
        "verify `app` at the first level: 2 proved, 1 disproved, 0 not proved
wrote `cheby.proofs`
a test that fails the same way:
test \"next_port is disproved\" {
  let _ = next_port(65_535)
}
"
    );
    assert_eq!(status, Some(1));
}

/// At the first level `Int` is the mathematical integers, and at the
/// strict level a sum must stay in the target's range: `i64` on native,
/// the safe integers on JS (D-2347, D-2846).
// @decisions: D-2347, D-2548, D-2846
#[test]
fn the_strict_level_proves_that_arithmetic_stays_in_range() {
    let main = "//! Sums.

fn add(a: Int, b: Int) -> Int {
  a + b
}

fn small(a: Int) -> Int
  requires a >= 0 && a < 1000
{
  a * 1000
}

fn main() {
  let _ = add(1, 2)
  let _ = small(3)
}
";
    let first = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&first) else {
        return;
    };
    assert_eq!((status, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        "verify `app` at the first level: 2 proved, 0 disproved, 0 not proved\n\
         wrote `cheby.proofs`\n"
    );
    for target in ["native", "js"] {
        let table = format!("{VERIFIED}level = \"strict\"\ntarget = \"{target}\"\n");
        let strict = package(&table, &[("main.cheby", main)]);
        let Some((status, stdout, stderr)) = prove(&strict) else {
            return;
        };
        assert_eq!(status, Some(1), "{target}");
        assert!(
            stderr.starts_with("error[E0090]: arithmetic in `add` may overflow `Int`\n"),
            "{target}: {stderr}"
        );
        assert_eq!(stderr.matches("error[").count(), 1, "{target}: {stderr}");
        assert!(
            stdout.starts_with(&format!(
                "verify `app` at the strict level for {target}: 3 proved, 1 disproved, 0 not proved\n"
            )),
            "{target}: {stdout}"
        );
    }
}

/// A measure that does not shrink is disproved, a function that a contract
/// calls must terminate, and a local function with a `requires` clause cannot
/// be a value (D-2350, D-2351, D-2543, D-2851).
// @decisions: D-2350, D-2351, D-2543, D-2851
#[test]
fn termination_and_function_values_follow_the_rules_of_verified_modules() {
    let main = "//! Rules.

import std::list

fn loops(n: Int) -> Int
  requires n >= 0
  decreases n
{
  case n {
    0 => 0
    _ => loops(n + 1)
  }
}

fn spins(n: Int) -> Bool {
  case n {
    0 => True
    _ => spins(n - 1)
  }
}

fn guarded(n: Int) -> Int
  requires spins(n)
{
  n
}

fn halves(items: List<Int>) -> List<Int> {
  fn half(n: Int) -> Int
    requires n % 2 == 0
  {
    n / 2
  }
  list::map(items, half)
}

fn main() {
  let _ = loops(0)
  let _ = guarded(0)
  let _ = halves([2])
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, _, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    for expected in [
        "error[E0090]: the measure of `loops` may not decrease at this call\n",
        "error[E0092]: `spins` is called in a contract, so it must terminate, and its recursion needs a `decreases` clause\n",
        "error[E0092]: `half` has a `requires` clause, so a verified module cannot use it as a value\n",
        // `spins` is not a definition, so nothing shows `spins(0)`, and
        // the values that break the call rest on it (D-2852).
        "error[E0091]: a precondition of `guarded` may fail: `spins(n)`\n",
    ] {
        assert!(stderr.contains(expected), "{expected}{stderr}");
    }
    assert_eq!(stderr.matches("error[").count(), 4, "{stderr}");
    // A loop has no test: a call would not end.
    assert!(!stderr.contains("test \""), "{stderr}");
}

/// A closure that crosses a refined function type is proved for the
/// arguments that meet it, and a call through such a value proves its
/// arguments (D-2546).
// @decisions: D-2546, D-2847
#[test]
fn refined_function_types_are_proved_on_both_sides() {
    let main = "//! Refined function types.

type Small = Int where n => n >= 0 && n < 100

fn apply(f: fn(Small) -> Int, n: Small) -> Int {
  f(n)
}

fn call_bad(f: fn(Small) -> Int) -> Int {
  f(200)
}

fn main() {
  let _ = apply(fn(n) { 10 / (n + 1) }, 5)
  let _ = call_bad(fn(n) { n })
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    assert!(
        stderr.starts_with(
            "error[E0090]: a call in `call_bad` may break a refined parameter: `Small` (`n => n >= 0 && n < 100`)\n"
        ),
        "{stderr}"
    );
    assert_eq!(stderr.matches("error[").count(), 1, "{stderr}");
    assert!(
        stdout.contains(": 4 proved, 1 disproved, 0 not proved\n"),
        "{stdout}"
    );
}

/// What the prover cannot state is not proved, and is no disproof: `==` on
/// a type parameter, which may be a function type (D-2354, D-2848).
// @decisions: D-2354, D-2542, D-2848
#[test]
fn an_obligation_that_cannot_be_stated_is_not_proved() {
    let main = "//! Equality.

fn same<T>(a: T, b: T) -> Bool {
  a == b
}

fn main() {
  let _ = same(1, 2)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    assert!(
        stderr.starts_with("error[E0091]: `==` in `same` may reach a function value or a handle\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("= note: not proved: the prover cannot state it: "),
        "{stderr}"
    );
    assert_eq!(
        stdout,
        "verify `app` at the first level: 0 proved, 0 disproved, 1 not proved\n"
    );
}

/// A function outside the verified modules keeps its contract, which the
/// report lists, and std's `option::expect` proves its precondition at the
/// call that `@std_call_site` redirects (D-2346, D-2349, D-2843, D-2845).
// @decisions: D-2346, D-2349, D-2843, D-2845
#[test]
fn assumed_contracts_are_listed() {
    let billing = "//! Prices, not verified.

/// Twice `n`, at least 0.
pub fn double(n: Int) -> Int
  requires n >= 0
  ensures doubled => doubled >= 0
{
  n * 2
}
";
    let main = "//! Uses of contracts.

import std::option

import app::billing

fn total(n: Int) -> Int
  requires n >= 0
  ensures t => t >= 1
{
  billing::double(n) + 1
}

fn first(o: Option<Int>) -> Int {
  case o {
    Some(_) => option::expect(o, \"a value\")
    None => 0
  }
}

fn wrong(o: Option<Int>) -> Int {
  option::expect(o, \"a value\")
}

fn main() {
  let _ = total(1)
  let _ = first(None)
  let _ = wrong(Some(1))
}
";
    let package = package(
        VERIFIED,
        &[("main.cheby", main), ("billing.cheby", billing)],
    );
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    assert!(
        stderr.starts_with("error[E0090]: a precondition of `expect` may fail: `is_some(o)`\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("= note: it fails with o = None\n"),
        "{stderr}"
    );
    assert_eq!(stderr.matches("error[").count(), 1, "{stderr}");
    assert!(
        stdout.contains("\nassumed the contracts of `app::billing::double`\n"),
        "{stdout}"
    );
    assert!(stdout.contains("\n  let _ = wrong(None)\n"), "{stdout}");
}

/// A verified function that an `@external` replaces on one target keeps its
/// `ensures` there, so what others take from it is assumed there, and the
/// report says so (D-3059).
// @decisions: D-2349, D-3059
#[test]
fn a_contract_that_foreign_code_keeps_is_assumed_on_its_target() {
    let main = "//! Foreign code in place of a body.

@external(js, \"./code.mjs\", \"two\")
fn same(n: Int) -> Int
  ensures r => r == n
{
  n
}

/// Nothing is taken from it.
@external(js, \"./code.mjs\", \"two\")
fn silent(n: Int) -> Int {
  n
}

fn one() -> Int
  ensures r => r == 1
{
  let r = same(1)
  r
}

fn main() {
  let _ = one()
  let _ = silent(1)
}
";
    let foreign = "capabilities = [\"foreign\"]\n";
    let assumed = |table: &str| {
        let table = format!("{foreign}{VERIFIED}{table}");
        let package = package(
            &table,
            &[
                ("main.cheby", main),
                ("code.mjs", "export const two = () => 2n;\n"),
            ],
        );
        let (status, stdout, stderr) = prove(&package)?;
        assert_eq!((status, stderr.as_str()), (Some(0), ""), "{stdout}");
        let lines = package.text("cheby.proofs");
        assert!(lines.contains("app::one ensures #1 "), "{lines}");
        let said = stdout
            .lines()
            .find(|line| line.starts_with("assumed the contracts of "));
        Some(said.map(str::to_owned))
    };
    let Some(first) = assumed("") else {
        return;
    };
    let on_js = "assumed the contracts of `app::same` on js";
    assert_eq!(first.as_deref(), Some(on_js));
    let strict = |target: &str| assumed(&format!("level = \"strict\"\ntarget = \"{target}\"\n"));
    assert_eq!(strict("js").flatten().as_deref(), Some(on_js));
    assert_eq!(strict("native"), Some(None));
}

/// Values that break an obligation only through a value the prover does
/// not model are no disproof, and a counterexample is confirmed before it
/// is printed (D-2852, D-2845).
// @decisions: D-2852, D-2845
#[test]
fn a_counterexample_that_rests_on_an_unknown_value_is_not_a_disproof() {
    let main = "//! Counterexamples.

/// Counts down with no measure, so the prover knows nothing of its result.
fn count(n: Int) -> Int {
  case n {
    0 => 0
    _ => count(n - 1)
  }
}

fn positive(n: Int) -> Int {
  let m = count(n)
  assert m > 0
  m
}

fn small(n: Int) -> Int {
  assert n < 10
  n
}

fn main() {
  let _ = positive(1)
  let _ = small(1)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    assert!(
        stderr.contains("error[E0091]: an assertion in `positive` may fail: `m > 0`\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the failure rests on a value the prover does not model"),
        "{stderr}"
    );
    assert!(
        stderr.contains("error[E0090]: an assertion in `small` may fail: `n < 10`\n"),
        "{stderr}"
    );
    assert!(
        stdout
            .starts_with("verify `app` at the first level: 0 proved, 1 disproved, 1 not proved\n"),
        "{stdout}"
    );
    assert!(stdout.contains("test \"small is disproved\""), "{stdout}");
    assert!(!stdout.contains("positive is disproved"), "{stdout}");
}

/// A precondition that cannot hold is an error, and nothing of the body is
/// proved (D-2671).
// @decisions: D-2671
#[test]
fn a_precondition_that_cannot_hold_is_an_error() {
    let main = "//! Never.

fn never(n: Int) -> Int
  requires n > 0 && n < 0
{
  n / 0
}

fn main() {
  let _ = never
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, _, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1));
    assert!(
        stderr.starts_with("error[E0092]: the `requires` clauses of `never` cannot all hold\n"),
        "{stderr}"
    );
    assert!(!stderr.contains("divide"), "{stderr}");
}

/// The contract of an interface is no obligation of the interface. It is one of
/// the pair of a type and the interface, where verified code uses the type for
/// a bound (D-2577, D-2861).
// @decisions: D-2576, D-2577, D-2861
#[test]
fn an_interface_with_contracts_states_the_obligation_of_a_pair() {
    let main = "//! An interface with a contract, a type that meets it, and a call through a bound.

/// A value with a size.
interface Size {
  fn size(value: Self) -> Int
    ensures n => n >= 0
}

/// A count, never below zero here.
type Count {
  Count(Int)
}

fn size(value: Count) -> Int {
  let Count(n) = value
  case {
    n < 0 => 0
    _ => n
  }
}

/// The size of `value`, through its bound.
fn measure<T: Size>(value: T) -> Int {
  Size::size(value)
}

fn main() {
  let _ = measure(Count(3))
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        "verify `app` at the first level: 1 proved, 0 disproved, 0 not proved\n\
         wrote `cheby.proofs`\n"
    );
    assert_eq!(status, Some(0));
    let proofs = package.text("cheby.proofs");
    assert!(proofs.contains("app::Count meets app::Size "), "{proofs}");
}

/// A product of two unknowns at the strict level ends on the solver's limit
/// of steps, not on the guard of time: `n * n` may overflow, and the prover
/// says so at once on any machine (D-2879).
// @decisions: D-2348, D-2879
#[test]
fn nonlinear_arithmetic_ends_on_the_limit_of_steps() {
    let main = "//! Squares.

fn square(n: Int) -> Int {
  n * n
}

fn main() {
  let _ = square(3)
}
";
    let table = format!("{VERIFIED}level = \"strict\"\n");
    let package = package(&table, &[("main.cheby", main)]);
    let started = std::time::Instant::now();
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(status, Some(1));
    assert!(
        stderr.starts_with("error[E0090]: arithmetic in `square` may overflow `Int`\n"),
        "{stderr}"
    );
    assert!(stdout.contains("1 disproved, 0 not proved"), "{stdout}");
}

/// Two conditions that the prover does not model are not one: equality of
/// lists of floats is an unknown function of both lists, so what is known of
/// `a == b` says nothing of `a == c` (D-2887).
// @decisions: D-2345, D-2848, D-2887
#[test]
fn two_unknown_conditions_are_not_equal() {
    let other = "//! Not verified.

pub fn same(a: List<Float>, b: List<Float>) -> Bool
  ensures r => r == (a == b)
{
  a == b
}

pub fn need(a: List<Float>, c: List<Float>) -> Int
  requires a == c
{
  1
}
";
    let main = "//! Unknown equality.

import app::other

fn wrong(a: List<Float>, b: List<Float>, c: List<Float>) -> Int {
  case other::same(a, b) {
    True => other::need(a, c)
    False => 0
  }
}

fn right(a: List<Float>, b: List<Float>) -> Int {
  case other::same(a, b) {
    True => other::need(a, b)
    False => 0
  }
}

fn main() {
  let _ = wrong([1.0], [1.0], [2.0]) + right([1.0], [1.0])
}
";
    let package = package(VERIFIED, &[("main.cheby", main), ("other.cheby", other)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stderr}");
    assert!(
        stdout.contains("1 proved, 0 disproved, 1 not proved"),
        "{stdout}\n{stderr}"
    );
    assert!(stderr.contains("main.cheby:7:13"), "{stderr}");
}

/// A call through a function value proves its arguments wherever the value
/// comes from: a pattern, a field, a `Map` or a closure's parameter. A value
/// that goes where other arguments are allowed is not proved either
/// (D-2546, D-2888).
// @decisions: D-2546, D-2553, D-2888
#[test]
fn a_function_value_keeps_what_it_accepts() {
    let main = "//! Handlers in data.

import std::map
import std::option

type Port = Int where p => p > 0

type Big = Int where n => n > 100

type Server {
  handle: fn(Port) -> Int,
}

fn picked(handler: Option<fn(Port) -> Int>) -> Int {
  case handler {
    Some(h) => h(0)
    None => 0
  }
}

fn read(server: Server) -> Int {
  let handle = server.handle
  handle(-1)
}

fn found(handlers: map::Map<String, fn(Port) -> Int>) -> Int {
  case map::get(handlers, \"a\") {
    Some(h) => h(-2)
    None => 0
  }
}

fn passed(handler: Option<fn(Port) -> Int>) -> Option<Int> {
  option::map(handler, fn(h) { h(-3) })
}

fn apply(f: fn(Int) -> Int, n: Int) -> Int {
  f(n)
}

fn widened(h: fn(Port) -> Int) -> Int {
  apply(h, -4)
}

fn big(n: Big) -> Int {
  n
}

fn narrowed() -> Int {
  let h: fn(Port) -> Int = big
  h(1)
}

fn fine(server: Server, handler: Option<fn(Port) -> Int>, port: Port) -> Int {
  case handler {
    Some(h) => h(port) + server.handle(1)
    None => server.handle(port)
  }
}

fn main() {
  let server = Server { handle: fn(p) { p } }
  let _ = picked(None) + read(server) + found(map::new()) + widened(server.handle) + narrowed()
  let _ = passed(None)
  let _ = fine(server, None, 1)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stderr}");
    for line in [16, 23, 28, 34, 42, 50] {
        assert!(
            stderr.contains(&format!("main.cheby:{line}:")),
            "line {line}: {stdout}\n{stderr}"
        );
    }
    assert_eq!(stderr.matches("error[").count(), 6, "{stdout}\n{stderr}");
}

/// The condition of a written function type holds for the closure written
/// there, and for no closure inside the expression around it (D-2888).
// @decisions: D-2546, D-2888
#[test]
fn an_inner_closure_does_not_cross_the_outer_type() {
    let main = "//! A closure in a block.

type Port = Int where p => p > 0

fn run() -> Int {
  let h: fn(Port) -> Int = {
    let g = fn(p: Int) { 10 / p }
    let _ = g(0)
    g
  }
  h(1)
}

fn main() {
  let _ = run()
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("`run` may divide by zero"), "{stderr}");
}

/// A counterexample writes `Bool` as Cheby does, so its test compiles and
/// fails (D-2547, D-2850).
// @decisions: D-2547, D-2850, D-2891
#[test]
fn a_counterexample_writes_true_and_false() {
    let main = "//! A flag.

fn less(flag: Bool, n: Int) -> Int
  requires n > 0
  ensures r => r > 0
{
  case flag {
    True => n
    False => n - 1
  }
}

fn main() {
  let _ = less(True, 1)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains("flag = False, n = 1"), "{stderr}");
    let (_, test) = stdout.split_once("fails the same way:\n").unwrap();
    assert!(test.contains("less(False, 1)"), "{test}");
    let path = package.path().join("src/main.cheby");
    std::fs::write(&path, format!("{main}\n{test}")).unwrap();
    let mut cmd = Command::new(CHEBY);
    cmd.args(["--color=never", "test"])
        .current_dir(package.path())
        .env(CACHE_ENV, package.cache.path());
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(out.status, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(
        format!("{}{}", out.stdout, out.stderr).contains("postcondition failed: r > 0"),
        "{}\n{}",
        out.stdout,
        out.stderr
    );
}

/// A record update through field paths builds one copy of what the paths
/// share, with all of its new fields, and the copy is a construction: it is
/// proved, or disproved, once (D-1642, D-2894).
// @decisions: D-1642, D-2894
#[test]
fn a_field_path_builds_one_value_on_the_way() {
    let main = "//! Charts.

type Range {
  low: Int,
  high: Int,
}
  invariant range => range.low <= range.high

type Chart {
  axis: Range,
  scale: Int,
}

fn wide(chart: Chart) -> Chart {
  Chart { ..chart, axis.low: 7, axis.high: 9 }
}

fn lost(chart: Chart) -> Chart {
  Chart { ..chart, axis.low: 7 }
}

fn main() {
  let chart = Chart { axis: Range { low: 1, high: 8 }, scale: 1 }
  let _ = lost(wide(chart))
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stdout.contains("2 proved, 1 disproved"), "{stdout}");
    assert_eq!(stderr.matches("error[").count(), 1, "{stderr}");
    assert!(stderr.contains("main.cheby:19:3"), "{stderr}");
    let lines = package.text("cheby.proofs");
    assert!(lines.contains("app::wide invariant #1 "), "{lines}");
    assert!(!lines.contains("app::lost"), "{lines}");
}

/// A recursion whose calls shrink different parameters and grow the others
/// can go on forever, so it needs a measure, through an operator and through
/// an alternative that binds the whole too. One with an order of its
/// parameters needs none (D-2351, D-2889).
// @decisions: D-2351, D-2845, D-2889
#[test]
fn a_structural_recursion_needs_one_order() {
    let main = "//! Two numbers.

type N {
  Z,
  S(N),
}

fn swap(a: N, b: N) -> Bool {
  case a, b {
    S(ra), _ => !swap(ra, S(b))
    Z, S(rb) => swap(S(Z), rb)
    Z, Z => True
  }
}

fn rest(items: List<Int>) -> Bool {
  case items {
    [_, _, ..others] | others => !rest(others)
  }
}

fn nested(a: N, b: N) -> Bool {
  case a, b {
    S(ra), S(rb) => nested(ra, S(S(b))) && nested(a, rb)
    _, _ => True
  }
}

fn uses(n: Int) -> Int
  requires swap(Z, S(Z)) || rest([]) || nested(Z, Z)
{
  n
}

fn main() {
  let _ = uses(1)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    for (name, needs) in [("swap", true), ("rest", true), ("nested", false)] {
        assert_eq!(
            stderr.contains(&format!("error[E0092]: `{name}` is called in a contract")),
            needs,
            "{name}: {stderr}"
        );
    }
}

/// A recursion through an operator is a recursion (D-2889).
// @decisions: D-2889
#[test]
fn a_recursion_through_an_operator_needs_a_measure() {
    let main = "//! A sum that never ends.

type N {
  N(Int),
}

fn add(a: N, b: N) -> N {
  a + b
}

fn uses(n: Int) -> Int
  requires N(1) + N(2) == N(3)
{
  n
}

fn main() {
  let _ = uses(1)
}
";
    let package = package(VERIFIED, &[("main.cheby", main)]);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("error[E0092]: `add` is called in a contract"),
        "{stderr}"
    );
}

/// A solver that answers every query with the text of the file
/// `z3.answer` beside it, and adds a line to `z3.log` for each run. With
/// `unsat` it proves what is false, so a build that leaves out a check
/// shows it by going on.
#[cfg(unix)]
struct Credulous {
    dir: FreshDir,
}

#[cfg(unix)]
impl Credulous {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = FreshDir::create("cli-verify-credulous").unwrap();
        let z3 = dir.path().join("z3");
        std::fs::write(
            &z3,
            format!(
                "#!/bin/sh\ninput=$(cat)\necho run >> \"$0.log\"\ncase \"$input\" in\n  \
                 *:version*) printf '(:version \"%s\")\\nunsat\\n' '{}' ;;\n  \
                 *) cat \"$0.answer\" ;;\nesac\n",
                pinned_version()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&z3, std::fs::Permissions::from_mode(0o755)).unwrap();
        let solver = Self { dir };
        solver.answer("unsat");
        solver
    }

    fn answer(&self, answer: &str) {
        std::fs::write(self.dir.path().join("z3.answer"), format!("{answer}\n")).unwrap();
    }

    /// Runs `cheby verify` with it, and gives how often it was started.
    fn verify(&self, package: &Package, args: &[&str]) -> (RunOutput, usize) {
        let log = self.dir.path().join("z3.log");
        let _ = std::fs::remove_file(&log);
        let z3 = self.dir.path().join("z3").display().to_string();
        let out = package.verify(args, &[("CHEBY_Z3", &z3)]);
        let runs = std::fs::read_to_string(&log).map_or(0, |text| text.lines().count());
        (out, runs)
    }
}

/// A package whose one contract is broken: `least(0)` is not positive.
#[cfg(unix)]
const BROKEN: &str = "//! Prices.

/// The least price from `n` up.
pub fn least(n: Int) -> Int
  ensures price => price > 0
{
  n
}
";

#[cfg(unix)]
const BROKEN_MAIN: &str = "//! A package to verify.

import std::io

import app::billing

fn main() {
  let price = billing::least(0)
  io::println(\"{price}\")
}

test \"the least price\" {
  assert billing::least(0) == 0
}
";

#[cfg(unix)]
fn broken() -> Package {
    package(
        "\n[verify]\nmodules = [\"app::billing\"]\n",
        &[("main.cheby", BROKEN_MAIN), ("billing.cheby", BROKEN)],
    )
}

/// Whether the check of `least`'s clause runs in every kind of build: both
/// targets, both profiles, `cheby test` and the REPL, each twice, so the
/// second reads what the first left in the cache.
#[cfg(unix)]
#[track_caller]
fn expect_check(package: &Package, runs: bool) {
    let executable = package.path().join("least");
    let exe = executable.display().to_string();
    for _ in 0..2 {
        for args in [
            &["run"][..],
            &["run", "--target", "js"],
            &["test"],
            &["test", "--target", "js"],
        ] {
            let out = package.cheby(args, &[], None);
            assert_eq!(
                out.status == Some(0),
                !runs,
                "{args:?}: {}{}",
                out.stdout,
                out.stderr
            );
            let shown = format!("{}{}", out.stdout, out.stderr);
            assert_eq!(shown.contains("price > 0"), runs, "{args:?}: {shown}");
        }
        for args in [
            &["build", "-o", &exe][..],
            &["build", "--release", "-o", &exe],
        ] {
            let out = package.cheby(args, &[], None);
            assert_eq!(out.status, Some(0), "{args:?}: {}", out.stderr);
            let out = process::run(Command::new(&executable), None, TIMEOUT).unwrap();
            assert_eq!(
                out.status == Some(0),
                !runs,
                "{args:?}: {}{}",
                out.stdout,
                out.stderr
            );
        }
        let out = package.cheby(
            &["repl"],
            &[],
            Some(b"import app::billing\nbilling::least(0)\n"),
        );
        let shown = format!("{}{}", out.stdout, out.stderr);
        assert_eq!(shown.contains("price > 0"), runs, "{shown}");
    }
}

/// As [`expect_check`], in `cheby run` alone.
#[cfg(unix)]
#[track_caller]
fn expect_check_in_run(package: &Package, runs: bool) {
    for args in [&["run"][..], &["run"], &["run", "--target", "js"]] {
        let out = package.cheby(args, &[], None);
        assert_eq!(out.stderr.contains("price > 0"), runs, "{}", out.stderr);
        assert_eq!(out.status == Some(0), !runs, "{args:?}: {}", out.stderr);
    }
}

/// A proved check is in no build, and an edit to the body, to the contract
/// or to the proof file brings it back in every one, through the build
/// cache (D-2536, D-2551, D-2885).
// @decisions: D-2536, D-2551, D-2558, D-2883, D-2885, D-2886
#[cfg(unix)]
#[test]
fn a_proved_check_leaves_every_build_until_an_edit() {
    let package = broken();
    let solver = Credulous::new();
    expect_check(&package, true);

    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(
        (out.status, out.stdout.as_str(), out.stderr.as_str()),
        (
            Some(0),
            "verify `app::billing` at the first level: 1 proved, 0 disproved, 0 not proved\n\
             wrote `cheby.proofs`\n",
            ""
        )
    );
    let proofs = package.text("cheby.proofs");
    assert!(
        proofs.starts_with("app::billing::least ensures #1 "),
        "{proofs}"
    );
    assert_eq!(proofs.lines().count(), 1);
    expect_check(&package, false);

    // The body.
    package.edit("src/billing.cheby", "  n\n}", "  n + 0\n}");
    expect_check(&package, true);
    let out = package.cheby(&["run"], &[], None);
    assert!(
        out.stderr.starts_with(
            "warning[W0019]: 1 line of `cheby.proofs` does not hold for this code\n \
             --> cheby.proofs:1:1\n"
        ),
        "{}",
        out.stderr
    );
    package.edit("src/billing.cheby", "  n + 0\n}", "  n\n}");
    expect_check_in_run(&package, false);

    // The contract.
    package.edit("src/billing.cheby", "price > 0", "0 < price && price > 0");
    expect_check_in_run(&package, true);
    package.edit("src/billing.cheby", "0 < price && price > 0", "price > 0");

    // The file: another hash, a conflict's marks around the line, no file.
    let hash = proofs.trim_end().rsplit(' ').next().unwrap();
    package.edit(
        "cheby.proofs",
        hash,
        &hash.chars().rev().collect::<String>(),
    );
    expect_check_in_run(&package, true);
    std::fs::write(
        package.path().join("cheby.proofs"),
        format!("<<<<<<< ours\n{proofs}"),
    )
    .unwrap();
    let out = package.cheby(&["run"], &[], None);
    assert_eq!((out.status, out.stdout.as_str()), (Some(0), "0\n"));
    assert!(
        out.stderr.contains("warning[W0019]: 1 line "),
        "{}",
        out.stderr
    );
    std::fs::remove_file(package.path().join("cheby.proofs")).unwrap();
    expect_check_in_run(&package, true);
}

/// `:reload` of an edited module brings its checks back in a session
/// (D-2883).
// @decisions: D-2551, D-2883
#[cfg(unix)]
#[test]
fn a_session_checks_what_it_reloads() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let package = broken();
    let (out, _) = Credulous::new().verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let mut child = Command::new(CHEBY)
        .args(["--color=never", "repl"])
        .current_dir(package.path())
        .env(CACHE_ENV, package.cache.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    input
        .write_all(b"import app::billing\nbilling::least(0)\n")
        .unwrap();
    let mut line = String::new();
    while !line.contains('0') {
        line.clear();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
    }
    package.edit("src/billing.cheby", "  n\n}", "  n + 0\n}");
    input.write_all(b":reload\nbilling::least(0)\n").unwrap();
    drop(input);
    let rest = child.wait_with_output().unwrap();
    let shown = String::from_utf8_lossy(&rest.stderr);
    assert!(shown.contains("price > 0"), "{shown}");
}

/// A build reads the file of each dependency, whose hashes are those of the
/// package built alone, and does not warn about it (D-2538, D-2881).
// @decisions: D-2538, D-2881, D-2886
#[cfg(unix)]
#[test]
fn the_lines_of_a_dependency_hold_where_it_is_used() {
    let library = package(
        "kind = \"library\"\n\n[verify]\nmodules = [\"app\", \"app::billing\"]\n",
        &[
            (
                "main.cheby",
                "//! A library whose modules read each other.

import app::billing

/// The least price of all.
pub fn floor() -> Int
  ensures price => price > 0
{
  let price = billing::least(0)
  price
}
",
            ),
            ("billing.cheby", BROKEN),
        ],
    );
    let (out, _) = Credulous::new().verify(&library, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(library.text("cheby.proofs").lines().count(), 2);
    let user = package(
        &format!(
            "\n[dependencies]\nprices = {{ path = \"../{}\" }}\n",
            library.path().file_name().unwrap().display()
        ),
        &[(
            "main.cheby",
            "//! Uses a proved package.

import std::io

import prices

fn main() {
  let price = prices::floor()
  io::println(\"{price}\")
}
",
        )],
    );
    for args in [&["run"][..], &["run"], &["run", "--target", "js"]] {
        let out = user.cheby(args, &[], None);
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (Some(0), "0\n", ""),
            "{args:?}"
        );
    }
    library.edit("src/billing.cheby", "  n\n}", "  n + 0\n}");
    for args in [&["run"][..], &["run"], &["run", "--target", "js"]] {
        let out = user.cheby(args, &[], None);
        assert_ne!(out.status, Some(0), "{args:?}");
        assert!(out.stderr.contains("price > 0"), "{args:?}: {}", out.stderr);
        assert!(!out.stderr.contains("W0019"), "{args:?}: {}", out.stderr);
    }
}

/// A run takes the answers of the one before, and `--check` takes none, so
/// its verdict rests on no earlier run. It writes nothing, and fails when
/// the file would change (D-2354, D-2571, D-2669).
// @decisions: D-2354, D-2571, D-2669, D-2670, D-2885, D-2892
#[cfg(unix)]
#[test]
fn check_proves_again_and_compares_the_file() {
    let package = broken();
    let solver = Credulous::new();
    // No file yet: the check of the solver, and one query.
    let (out, runs) = solver.verify(&package, &["--check"]);
    assert_eq!((out.status, runs), (Some(1), 2));
    assert_eq!(
        out.stderr,
        "error: `cheby.proofs` does not hold what `cheby verify` proves: `app::billing::least \
         ensures #1` is proved and has no line\nhelp: run `cheby verify` and commit the file\n"
    );
    assert!(!package.path().join("cheby.proofs").exists());

    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let proofs = package.text("cheby.proofs");
    // The second run asks nothing.
    let (out, runs) = solver.verify(&package, &[]);
    assert_eq!((out.status, runs), (Some(0), 1), "{}", out.stderr);
    assert!(!out.stdout.contains("wrote"), "{}", out.stdout);
    let (out, runs) = solver.verify(&package, &["--check"]);
    assert_eq!((out.status, runs), (Some(0), 2), "{}", out.stderr);

    // The solver finds the fault now: a run believes the earlier answer, and
    // `--check` does not.
    solver.answer("sat");
    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let (out, _) = solver.verify(&package, &["--check"]);
    assert_eq!(out.status, Some(1));
    assert!(
        out.stderr
            .contains("`app::billing::least ensures #1` is not proved"),
        "{}",
        out.stderr
    );
    assert_eq!(package.text("cheby.proofs"), proofs);

    // A line for other code.
    solver.answer("unsat");
    package.edit("src/billing.cheby", "  n\n}", "  n + 0\n}");
    let (out, _) = solver.verify(&package, &["--check"]);
    assert_eq!(out.status, Some(1));
    assert!(
        out.stderr.contains("was proved for other code"),
        "{}",
        out.stderr
    );
    assert_eq!(package.text("cheby.proofs"), proofs);
}

/// An obligation that ends on the time guard is not proved: it gets no
/// line, no later run takes the answer, and `--check` fails with a message
/// that names the guard (D-2879).
// @decisions: D-2879, D-2885, D-3075
#[cfg(unix)]
#[test]
fn the_time_guard_proves_nothing() {
    let package = broken();
    let solver = Credulous::new();
    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    solver.answer("timeout");
    let guard = "the solver did not finish in 60 seconds, which a busy machine can cause: run \
                 `cheby verify` again when it does less";
    let (out, _) = solver.verify(&package, &["--check"]);
    assert_eq!(out.status, Some(1));
    assert!(out.stderr.contains(guard), "{}", out.stderr);
    assert!(out.stderr.contains("is not proved"), "{}", out.stderr);

    // An edit that no earlier answer covers.
    package.edit("src/billing.cheby", "price > 0", "price > 1");
    for _ in 0..2 {
        let (out, runs) = solver.verify(&package, &[]);
        assert_eq!((out.status, runs), (Some(1), 2));
        assert!(out.stderr.contains(guard), "{}", out.stderr);
        assert!(!package.path().join("cheby.proofs").exists());
    }
}

/// A run for one module keeps the lines of the other verified ones as they
/// are and drops those of a module that is not verified any more, and the
/// file goes with its last line (D-2571, D-2892).
// @decisions: D-2571, D-2892
#[cfg(unix)]
#[test]
fn a_run_keeps_the_lines_it_was_not_asked_about() {
    let rates = BROKEN.replace("least", "rate");
    let package = package(
        "\n[verify]\nmodules = [\"app::billing\", \"app::rates\"]\n",
        &[
            ("main.cheby", BROKEN_MAIN),
            ("billing.cheby", BROKEN),
            ("rates.cheby", &rates),
        ],
    );
    let solver = Credulous::new();
    let (out, _) = solver.verify(&package, &["app::rates"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let first = package.text("cheby.proofs");
    assert!(first.starts_with("app::rates::rate ensures #1 "), "{first}");
    let (out, _) = solver.verify(&package, &["app::billing"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let both = package.text("cheby.proofs");
    assert_eq!(both.lines().count(), 2, "{both}");
    assert!(both.ends_with(&first), "{both}");
    // A line that is stale stays until its own module is proved.
    package.edit("src/rates.cheby", "  n\n}", "  n + 0\n}");
    let (out, _) = solver.verify(&package, &["app::billing"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(package.text("cheby.proofs"), both);

    package.edit("cheby.toml", "\"app::billing\", ", "");
    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(package.text("cheby.proofs").lines().count(), 1);
    package.edit("cheby.toml", "\"app::rates\"", "");
    let (out, _) = solver.verify(&package, &["--check"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let (out, _) = solver.verify(&package, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(!package.path().join("cheby.proofs").exists());
}

/// A definition whose recursion is not shown to end proves anything, so what
/// reads it gets no line, also when the run was not asked about it, and nor
/// does a function whose precondition cannot hold (D-2351, D-2671, D-2893).
// @decisions: D-2351, D-2671, D-2893
#[test]
fn a_proof_that_rests_on_nothing_gets_no_line() {
    let grow = "//! A definition that does not end.

/// Never smaller.
pub fn grow(n: Int) -> Int
  decreases n
{
  case {
    n <= 0 => 0
    _ => grow(n + 1) + 1
  }
}
";
    let main = "//! Reads it.

import app::grow

fn reads(n: Int) -> Int
  ensures result => result == grow::grow(n)
{
  grow::grow(n)
}

fn never(n: Int) -> Int
  requires n > 0 && n < 0
{
  10 / n
}

fn sound(n: Int) -> Int
  ensures result => result == n
{
  n
}

fn main() {
  let _ = reads(0)
  let _ = sound(1)
}
";
    let package = package(
        "\n[verify]\nmodules = [\"app\", \"app::grow\"]\n",
        &[("main.cheby", main), ("grow.cheby", grow)],
    );
    let Some(z3) = real_z3() else {
        return;
    };
    let out = package.verify(&["app"], &[("CHEBY_Z3", &z3)]);
    assert_eq!(out.status, Some(1), "{}", out.stdout);
    assert!(out.stderr.contains("src/grow.cheby"), "{}", out.stderr);
    let proofs = package.text("cheby.proofs");
    let places: Vec<&str> = proofs
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(item, _)| item)
        .collect();
    assert_eq!(places, ["app::sound"], "{proofs}");
}

/// A verified module whose function values go where code that nothing proved
/// may call them: to foreign code, into a `Map` and through an interface.
const CALLBACKS: &str = "//! Hands callbacks on.

import std::map

/// A port that a server can listen on.
pub type Port = Int where p => p > 0

/// `f` as foreign code got it.
@external(native, \"app_keep\")
@external(js, \"./host.mjs\", \"keep\")
fn keep(f: fn(Port) -> Int) -> fn(Int) -> Int

/// `f`, through foreign code.
pub fn kept(f: fn(Port) -> Int) -> fn(Int) -> Int {
  keep(f)
}

/// A closure that relies on its own parameter's type, through foreign code.
pub fn halved() -> fn(Int) -> Int {
  keep(fn(port: Port) { port / 2 })
}

/// A `Map` that holds `f`.
pub fn table(f: fn(Port) -> Int) -> map::Map<String, fn(Port) -> Int> {
  map::from_list([(\"f\", f)])
}

/// What calls a function with a port.
pub interface Serve {
  /// Calls `f` with a port.
  fn serve(value: Self, f: fn(Port) -> Int) -> Int
}

/// `f`, called by `value`.
pub fn run<S: Serve>(value: S, f: fn(Port) -> Int) -> Int {
  Serve::serve(value, f)
}
";

const CALLBACKS_MAIN: &str = "//! Calls what a verified module handed on, with no port.

import std::duration
import std::env
import std::io
import std::map
import std::time

import app::ports

type Zero {
  Zero,
}

fn serve(_value: Zero, f: fn(Int) -> Int) -> Int {
  f(0)
}

fn main() {
  let f = case env::args() {
    [\"closure\"] => ports::halved()
    _ => ports::kept(fn(n) { n })
  }
  let _ = f(1)
  io::println(\"called\")
  let _ = f(0)
  // JavaScript runs each call in a fiber of its own.
  time::sleep(duration::milliseconds(50))
}

test \"a map\" {
  let assert Some(f) = map::get(ports::table(fn(n) { n }), \"f\")
  assert f(1) == 1
  let _ = f(0)
}

test \"an interface\" {
  let _ = ports::run(Zero, fn(n) { n })
}
";

/// Each test and each run of [`CALLBACKS_MAIN`] fails at the condition of
/// `Port`, on both targets and in both profiles.
#[track_caller]
fn expect_wrapped(package: &Package) {
    const FAILED: &str = "precondition failed: Port: p > 0";
    for flags in [
        &[][..],
        &["--release"],
        &["--target", "js"],
        &["--target", "js", "--release"],
    ] {
        let out = package.cheby(&[&["test"], flags].concat(), &[], None);
        let shown = format!("{}{}", out.stdout, out.stderr);
        assert_eq!(out.status, Some(1), "{flags:?}: {shown}");
        assert_eq!(shown.matches(FAILED).count(), 2, "{flags:?}: {shown}");
        assert!(shown.contains("0 passed; 2 failed"), "{flags:?}: {shown}");
        for callback in ["parameter", "closure"] {
            let args = [&["run"], flags, &["--", callback]].concat();
            let out = package.cheby(&args, &[], None);
            assert_eq!(out.stdout, "called\n", "{args:?}: {}", out.stderr);
            assert_eq!(
                out.stderr.matches(FAILED).count(),
                1,
                "{args:?}: {}",
                out.stderr
            );
        }
    }
}

/// A function value that a verified module gives to foreign code, puts in a
/// `Map` or passes through an interface keeps a wrapper, since code that
/// nothing proved may call it (D-2904). The wrapper of the parameter that
/// goes on to foreign code is left out, and the one that the `@external`
/// function makes stays. A call through an interface that wraps an argument
/// is not proved.
// @decisions: D-2882, D-2899, D-2903, D-2904
#[test]
#[cfg_attr(windows, ignore = "C compiles on Windows are M6 (D-935)")]
fn a_function_value_that_leaves_a_verified_module_stays_wrapped() {
    let package = package(
        "capabilities = [\"foreign\"]\n\n[native]\nsources = [\"src/host.c\"]\n\n\
         [verify]\nmodules = [\"app::ports\"]\n",
        &[
            ("main.cheby", CALLBACKS_MAIN),
            ("ports.cheby", CALLBACKS),
            (
                "host.c",
                "#include <cheby.h>\n\n\
                 cheby_value *app_keep(cheby_value *f) { return cheby_ffi_dup(f); }\n",
            ),
            ("host.mjs", "export const keep = (f) => f;\n"),
        ],
    );
    expect_wrapped(&package);

    // A solver that proves everything: what it leaves out is all that a
    // proof may leave out.
    #[cfg(unix)]
    {
        let (out, _) = Credulous::new().verify(&package, &[]);
        assert_eq!(out.status, Some(1), "{}{}", out.stdout, out.stderr);
        assert!(
            out.stderr
                .contains("the interface wraps function values at a call"),
            "{}",
            out.stderr
        );
        let proofs = package.text("cheby.proofs");
        assert!(proofs.contains("app::ports::kept wrapper #1 "), "{proofs}");
        for kept in ["table wrapper", "run wrapper", "keep wrapper"] {
            assert!(!proofs.contains(kept), "{proofs}");
        }
        expect_wrapped(&package);
        std::fs::remove_file(package.path().join("cheby.proofs")).unwrap();
    }

    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    // What is not proved is the call through the interface: that `f` goes
    // where other arguments may come, and what the interface checks.
    assert_eq!(status, Some(1), "{stdout}{stderr}");
    assert!(
        stdout.contains(" 0 disproved, 2 not proved"),
        "{stdout}{stderr}"
    );
    assert!(
        package
            .text("cheby.proofs")
            .contains("app::ports::kept wrapper #1 ")
    );
    expect_wrapped(&package);
}

/// The module of `a_verified_function_checks_its_clauses_as_a_value`.
const SHARES: &str = "//! Shares.

/// Each part of `total` split in `parts`.
pub fn share(total: Int, parts: Int) -> Int
  requires parts > 0
{
  total / parts
}

pub exposed type Pot {
  Pot(Int),
}

/// The pot's coins in groups of `n`.
pub fn add(a: Pot, b: Pot) -> Pot
  requires size(b) > 0
{
  let Pot(coins) = a
  Pot(coins / size(b))
}

pub fn size(pot: Pot) -> Int {
  let Pot(coins) = pot
  coins
}

/// These promise what holds only under their clauses.
pub fn neg(pot: Pot) -> Pot
  requires size(pot) > 0
  ensures owed => size(owed) < 0
{
  Pot(-size(pot))
}

pub fn compare(a: Pot, b: Pot) -> Order
  requires size(a) > 0
  ensures _ => size(a) > 0
{
  case size(a) < size(b) {
    True => Less
    False => Greater
  }
}

pub type Parts = Int where n => n > 0

pub fn kept(parts: Parts) -> Int
  ensures n => n > 0
{
  parts
}

pub fn first(all: List<Parts>) -> Int
  ensures n => n > 0
{
  case all {
    [n, ..] => n
    [] => 1
  }
}

/// Its functions ask for less than those of `Pot` do.
pub interface Split {
  fn split(value: Self) -> Int
  fn parted(value: Self, parts: Int) -> Int
}

pub fn split(pot: Pot) -> Int
  requires size(pot) > 0
  ensures n => n > 0
{
  size(pot)
}

pub fn parted(pot: Pot, parts: Parts) -> Int
  ensures n => n > 0
{
  let _ = pot
  parts
}
";

/// Every way that the unproved `main` reaches a function of `shares` with
/// arguments that its proof excludes.
const SHARES_MAIN: &str = "//! Calls what is proved.

import std::fiber
import std::io
import std::list
import std::ops
import std::string

import app::shares

type Splitter {
  split: fn(Int, Int) -> Int,
}

fn attempt(f: fn() -> Int) {
  let line = case fiber::scope(fn(_) { f() }) {
    Ok(value) => \"returned {value}\"
    Err(failure) => string::replace(fiber::show(failure), \"\\n\", \";\")
  }
  io::println(line)
}

fn sum<T: ops::Add>(a: T, b: T) -> T {
  a + b
}

fn split<T: shares::Split>(value: T) -> Int {
  shares::Split::split(value)
}

fn parted<T: shares::Split>(value: T, parts: Int) -> Int {
  shares::Split::parted(value, parts)
}

fn main() {
  let none = list::length::<Int>([])
  attempt(fn() { shares::share(12, none) })
  attempt(fn() {
    let f = shares::share
    f(12, none)
  })
  attempt(fn() { list::fold([none], 12, shares::share) })
  attempt(fn() {
    let splitter = Splitter { split: shares::share }
    (splitter.split)(12, none)
  })
  attempt(fn() { shares::size(shares::Pot(12) + shares::Pot(none)) })
  attempt(fn() { shares::size(sum(shares::Pot(12), shares::Pot(none))) })
  let empty = shares::Pot(none)
  attempt(fn() { shares::size(-empty) })
  attempt(fn() {
    case empty < empty {
      True => 1
      False => 0
    }
  })
  attempt(fn() {
    let f = shares::kept
    f(none)
  })
  attempt(fn() { list::sum(list::map([none], shares::kept), 0) })
  attempt(fn() { list::sum(list::map([[none]], shares::first), 0) })
  attempt(fn() { split(empty) })
  attempt(fn() { parted(empty, none) })
  attempt(fn() {
    let held: dyn shares::Split = empty
    shares::Split::split(held)
  })
  attempt(fn() {
    let held: dyn shares::Split = empty
    shares::Split::parted(held, none)
  })
}
";

/// What `main` prints, on each target and in both profiles.
fn expect_clauses_checked(package: &Package) {
    let failed = |at: &str, text: &str| {
        format!("panicked at {at}:;precondition failed: {text};  left: 0; right: 0\n")
    };
    let expected = [
        failed("src/main.cheby:37:18", "parts > 0"),
        failed("src/main.cheby:39:13", "parts > 0"),
        failed("src/main.cheby:42:41", "parts > 0"),
        failed("src/main.cheby:44:38", "parts > 0"),
        failed("src/main.cheby:47:31", "size(b) > 0"),
        failed("src/shares.cheby:16:12", "size(b) > 0"),
        failed("src/main.cheby:50:31", "size(pot) > 0"),
        failed("src/main.cheby:52:10", "size(a) > 0"),
        failed("src/main.cheby:58:13", "Parts: n > 0"),
        failed("src/main.cheby:61:46", "Parts: n > 0"),
        failed("src/main.cheby:62:48", "Parts: n > 0").replace('\n', "; value: element 0 of all\n"),
        // Through a bound, then through a `dyn` value.
        failed("src/shares.cheby:69:12", "size(pot) > 0"),
        failed("src/shares.cheby:75:32", "Parts: n > 0"),
        failed("src/shares.cheby:69:12", "size(pot) > 0"),
        failed("src/shares.cheby:75:32", "Parts: n > 0"),
    ]
    .concat();
    for args in [
        ["run", "--target", "native"].as_slice(),
        &["run", "--target", "native", "--release"],
        &["run", "--target", "js"],
        &["run", "--target", "js", "--release"],
    ] {
        // JavaScript output needs `std::digest`, on Windows from M6 (D-2130).
        if cfg!(windows) && args.contains(&"js") {
            continue;
        }
        let out = package.cheby(args, &[], None);
        assert_eq!(out.status, Some(0), "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, expected, "{args:?}");
    }
}

/// A proof of a function's body relies on its `requires` clauses, and builds
/// leave out the checks that it proved. So every call from code that nothing
/// proved checks the clauses and the refined aliases of the parameters: by name,
/// through a function value, as an operator, through a bound and through a
/// `dyn` value, on each target and in both profiles, with a `cheby.proofs` in
/// place as without one.
// @decisions: D-2950, D-2952, D-2953, D-2882
#[test]
fn a_verified_function_checks_its_clauses_as_a_value() {
    let package = package(
        "\n[verify]\nmodules = [\"app::shares\"]\n",
        &[("main.cheby", SHARES_MAIN), ("shares.cheby", SHARES)],
    );
    expect_clauses_checked(&package);
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(0), "{stdout}{stderr}");
    let proofs = package.text("cheby.proofs");
    for line in [
        "app::shares::share division #1 ",
        "app::shares::add division #1 ",
        "app::shares::neg ensures #1 ",
        "app::shares::compare ensures #1 ",
        "app::shares::kept ensures #1 ",
        "app::shares::first ensures #1 ",
        "app::shares::split ensures #1 ",
        "app::shares::parted ensures #1 ",
    ] {
        assert!(proofs.contains(line), "{proofs}");
    }
    expect_clauses_checked(&package);
}

/// A module that names functions with `requires` clauses as values.
const VALUES: &str = "//! Function values in a verified module.

import std::list

type Natural = Int where n => n >= 0

fn half(n: Int) -> Int
  requires n >= 0
{
  n / 2
}

fn apply(f: fn(Natural) -> Int, n: Natural) -> Int {
  f(n)
}

fn total(n: Int) -> Int
  requires n == n
{
  n
}

fn kept(n: Natural) -> Int {
  apply(half, n)
}

fn holds(items: List<Int>) -> List<Int> {
  list::map(items, total)
}

fn halves(items: List<Int>) -> List<Int> {
  list::map(items, half)
}

type Coin {
  cents: Int,
}

fn show(coin: Coin) -> String
  requires coin.cents < 100
{
  let _ = coin
  \"a coin\"
}

/// A call by name, which has a line.
fn direct() -> Int {
  half(4)
}

fn label(coin: Coin) -> String {
  \"{coin}\"
}

fn shown(coin: Coin) -> dyn Show {
  coin
}

fn main() {
  let _ = kept(4)
  let _ = holds([1])
  let _ = halves([2])
  let coin = Coin { cents: 5 }
  let _ = label(coin)
  let _ = shown(coin)
  let _ = direct()
}
";

/// A verified module may name a function with `requires` clauses as a value.
/// Its clauses are proved for every argument, or for those that the refined
/// function type it crosses allows, and are reported where they can fail. So
/// are those of an interpolated value's `show` and of a function that a
/// package holds. No line stands for any of these checks, whatever the solver
/// says, so no build leaves one out.
// @decisions: D-2956, D-2350, D-2546
#[test]
fn a_function_with_clauses_is_proved_as_a_value() {
    let package = package(VERIFIED, &[("main.cheby", VALUES)]);
    #[cfg(unix)]
    {
        let _ = Credulous::new().verify(&package, &[]);
        let proofs = package.text("cheby.proofs");
        assert!(proofs.contains("app::direct requires #1 "), "{proofs}");
        // The line of `kept` is that of the argument `n` of its call.
        for kept in [
            "kept requires #2",
            "holds requires",
            "halves requires",
            "label requires",
            "shown requires",
        ] {
            assert!(!proofs.contains(kept), "{proofs}");
        }
        let out = package.cheby(&["run"], &[], None);
        assert_eq!(out.status, Some(0), "{}", out.stderr);
        std::fs::remove_file(package.path().join("cheby.proofs")).unwrap();
    }
    let Some((status, stdout, stderr)) = prove(&package) else {
        return;
    };
    assert_eq!(status, Some(1), "{stdout}{stderr}");
    for (expected, at) in [
        (
            // An element of the list is the model's, so no run is shown (D-2958).
            "error[E0091]: a precondition of `half` may fail: `n >= 0`\n",
            "src/main.cheby:32:20",
        ),
        (
            "a precondition of `show` may fail: `coin.cents < 100`\n",
            "src/main.cheby:52:5",
        ),
        (
            "error[E0090]: `Coin` may break the contract of `Show`: a precondition of `show` \
             may fail: `coin.cents < 100`\n",
            "src/main.cheby:39:4",
        ),
    ] {
        let place = format!("{expected}  --> {at}\n");
        assert!(stderr.contains(&place), "{place}{stderr}");
    }
    assert_eq!(stderr.matches("error[").count(), 3, "{stderr}");
}
