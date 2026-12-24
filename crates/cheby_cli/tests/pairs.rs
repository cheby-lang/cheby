//! Proved pairs of a type and an interface in whole programs: which package's
//! line holds where, with the type, the interface and the use in three packages
//! (D-2993), tail calls through a proved pair (D-2992), and what the report
//! says of a pair that keeps its checks (D-2997).
//!
//! The solver is a script that proves everything, so a check that a build
//! leaves out shows as a program that goes on with a broken contract.
#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

/// Packages with a cache and a solver of their own.
struct Packages {
    dir: FreshDir,
    cache: FreshDir,
}

impl Packages {
    fn new() -> Self {
        let dir = FreshDir::create("pairs").unwrap();
        let version = include_str!("../src/verify/solver.rs")
            .lines()
            .find_map(|line| line.strip_prefix("pub(crate) const Z3_VERSION: &str = \""))
            .and_then(|rest| rest.strip_suffix("\";"))
            .unwrap();
        let script = format!(
            "#!/bin/sh\ninput=$(cat)\ncase \"$input\" in\n  *:version*) printf '(:version \
             \"%s\")\\nunsat\\n' '{version}' ;;\n  *'can hold'*) echo sat ;;\n  *) echo unsat ;;\nesac\n"
        );
        let z3 = dir.path().join("z3");
        std::fs::write(&z3, script).unwrap();
        std::fs::set_permissions(&z3, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            dir,
            cache: FreshDir::create("pairs-cache").unwrap(),
        }
    }

    /// Writes the package `name` with the rest of its manifest and the text of
    /// `main.cheby`.
    fn package(&self, name: &str, manifest: &str, main: &str) {
        let root = self.dir.path().join(name);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("cheby.toml"),
            format!("name = \"{name}\"\nversion = \"0.1.0\"\n{manifest}"),
        )
        .unwrap();
        std::fs::write(root.join("src/main.cheby"), main).unwrap();
    }

    fn cheby(&self, package: &str, args: &[&str]) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        process::clear_inherited(&mut cmd);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(self.dir.path().join(package))
            .env(CACHE_ENV, self.cache.path())
            .env("CHEBY_Z3", self.dir.path().join("z3"));
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    fn proofs(&self, package: &str) -> std::path::PathBuf {
        self.dir.path().join(package).join("cheby.proofs")
    }

    /// Proves `package`, and gives the report.
    fn verify(&self, package: &str) -> String {
        let out = self.cheby(package, &["verify"]);
        assert_eq!(out.status, Some(0), "{}{}", out.stdout, out.stderr);
        out.stdout
    }
}

/// The builds that every test runs in: native and JS, debug and release.
fn builds() -> Vec<Vec<&'static str>> {
    let mut out = vec![vec!["run"], vec!["run", "--release"]];
    match JsHost::from_env().unwrap() {
        Ok(host) => {
            let js = vec!["run", "--target", "js", "--host", host.name()];
            out.push(js.clone());
            out.push([js, vec!["--release"]].concat());
        }
        Err(why) => {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            eprintln!("native only: {why}");
        }
    }
    out
}

fn lines(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(place, _)| place.to_owned())
        .collect()
}

// @decisions: D-2993, D-2538
#[test]
fn a_pair_of_two_other_packages_holds_in_the_package_that_proved_it() {
    let packages = Packages::new();
    packages.package(
        "kinds",
        "kind = \"library\"\n",
        "//! A type.

/// A number.
pub type Num {
  n: Int,
}

/// A number.
pub fn num(n: Int) -> Num {
  Num { n }
}

/// Its rank.
pub fn rank(value: Num) -> Int {
  value.n
}
",
    );
    packages.package(
        "laws",
        "kind = \"library\"\n",
        "//! An interface.

/// A value with a rank.
pub interface Ranked {
  fn rank(value: Self) -> Int
    ensures r => r > 0 as \"ranked\"
}

/// The rank through the bound.
pub fn best<T: Ranked>(value: T) -> Int {
  let r = Ranked::rank(value)
  r
}
",
    );
    let uses = "
/// The rank of `n`.
pub fn ranked(n: Int) -> Int {
  let r = laws::best(kinds::num(n))
  r
}
";
    let dependencies =
        "\n[dependencies]\nkinds = { path = \"../kinds\" }\nlaws = { path = \"../laws\" }\n";
    packages.package(
        "other",
        &format!("kind = \"library\"\n{dependencies}"),
        &format!("//! Uses the pair too.\n\nimport kinds\nimport laws\n{uses}"),
    );
    packages.package(
        "app",
        &format!(
            "{dependencies}other = {{ path = \"../other\" }}\n\n[verify]\nmodules = [\"app\"]\n"
        ),
        &format!(
            "//! Uses the pair.

import std::env
import std::io

import kinds
import laws
import other
{uses}
fn main() {{
  let n = case env::args() {{
    [\"own\"] => ranked(0)
    _ => other::ranked(0)
  }}
  io::println(\"{{n}}\")
}}
"
        ),
    );
    packages.verify("app");
    let file = packages.proofs("app");
    assert_eq!(lines(&file), ["kinds#0.1::Num meets laws#0.1::Ranked"]);
    for build in builds() {
        let run = |calls: &str| packages.cheby("app", &[build.as_slice(), &["--", calls]].concat());
        let own = run("own");
        assert_eq!(
            (own.status, &*own.stdout),
            (Some(0), "0\n"),
            "{build:?}: {}",
            own.stderr
        );
        // Nobody proved what the other package does.
        let other = run("other");
        assert_eq!(other.status, Some(101), "{build:?}: {}", other.stdout);
        assert!(
            other.stderr.contains("ranked"),
            "{build:?}: {}",
            other.stderr
        );
    }
    // A file of a package that declares neither the type nor the interface, or
    // one of them, says nothing of another package's modules.
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    for package in ["kinds", "laws", "other"] {
        std::fs::write(packages.proofs(package), &text).unwrap();
        let own = packages.cheby("app", &["run", "--", "own"]);
        assert_eq!(own.status, Some(101), "{package}: {}", own.stdout);
        std::fs::remove_file(packages.proofs(package)).unwrap();
    }
}

/// Two functions that call each other in tail position, one through a bound.
const TAIL: &str = "//! Counts down through a bound.

import std::io

interface Down {
  fn down(value: Self, n: Int) -> Int
    ensures r => r >= 0

  fn under(value: Self, n: Int) -> Int
    requires n >= 0
    ensures r => r >= 0
}

type Walk {
  Walk,
}

fn down(value: Walk, n: Int) -> Int {
  case n <= 0 {
    True => 0
    False => next(value, n - 1)
  }
}

fn under(value: Walk, n: Int) -> Int {
  case n <= 0 {
    True => 0
    False => next_under(value, n - 1)
  }
}

fn next<T: Down>(value: T, n: Int) -> Int {
  Down::down(value, n)
}

fn next_under<T: Down>(value: T, n: Int) -> Int {
  Down::under(value, n)
}

fn main() {
  let a = next(Walk, 3_000_000)
  let b = next_under(Walk, 3_000_000)
  let c: dyn Down = Walk
  let d = Down::down(c, 3_000_000)
  io::println(\"{a} {b} {d}\")
}
";

// @decisions: D-2992, D-2552, D-2884
#[test]
fn a_tail_call_through_a_proved_pair_takes_constant_stack() {
    let packages = Packages::new();
    packages.package("app", "\n[verify]\nmodules = [\"app\"]\n", TAIL);
    packages.verify("app");
    let file = packages.proofs("app");
    assert!(
        lines(&file).contains(&"app::Walk meets app::Down".to_owned()),
        "{:?}",
        lines(&file)
    );
    for with_proofs in [true, false] {
        if !with_proofs {
            std::fs::remove_file(&file).unwrap();
        }
        for build in builds() {
            let out = packages.cheby("app", &build);
            assert_eq!(
                (out.status, &*out.stdout),
                (Some(0), "0 0 0\n"),
                "{build:?}, with proofs: {with_proofs}\n{}",
                out.stderr
            );
        }
    }
}

// @decisions: D-2997, D-2994
#[test]
fn the_report_names_a_pair_that_keeps_its_checks() {
    let packages = Packages::new();
    packages.package(
        "app",
        "\n[verify]\nmodules = [\"app\"]\n",
        "//! An interface that wraps function values.

import std::io

type Natural = Int where n => n >= 0

interface Runner {
  fn run(value: Self, f: fn(Natural) -> Int) -> Int
}

interface Named {
  fn name(value: Self) -> Int
    ensures r => r > 0
}

type A {
  A,
}

fn run(value: A, f: fn(Natural) -> Int) -> Int {
  let _ = value
  f(1)
}

fn name(value: A) -> Int {
  let _ = value
  1
}

fn use_it<T: Runner + Named>(value: T) -> Int {
  let _ = value
  1
}

fn main() {
  let n = use_it(A)
  io::println(\"{n}\")
}
",
    );
    let report = packages.verify("app");
    assert!(
        report.contains("left in the builds the checks of `app::A` as `app::Runner`: "),
        "{report}"
    );
    let lines = lines(&packages.proofs("app"));
    assert!(
        lines.contains(&"app::A meets app::Named".to_owned()),
        "{lines:?}"
    );
    assert!(
        !lines.contains(&"app::A meets app::Runner".to_owned()),
        "{lines:?}"
    );
}
