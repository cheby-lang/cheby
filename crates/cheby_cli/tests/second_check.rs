//! The second check of a warm command (D-2369): after a change of settings
//! every code record misses, so `cheby run`, `cheby test` and `cheby build`
//! check every module of the package after their lookups. They start nothing
//! again, parse no std module beyond std's own first use of the settings
//! (D-980), and give what a cold command gives.
//!
//! Every package gets a fresh `CHEBY_CACHE` of its own (D-1128). `cheby
//! build` links against the runtime archive next to `cheby`: `cargo build -p
//! cheby_rt_exe` comes first (D-929).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// Private and public items and tests in an order that no encoding has, so a
/// def that kept the number of a decoded interface would name another item.
const MAIN: &str = "//! Root.

import std::io

import app::shapes

test \"a private function\" {
  assert zeta(2) == 5
}

fn zeta(n: Int) -> Int {
  n * 2 + offset
}

const offset: Int = 1

@target(js)
test \"only on js\" {
  assert alpha() == \"a\"
}

/// First by name, last by place.
pub fn alpha() -> String {
  \"a\"
}

fn main() {
  let area = shapes::area(shapes::square(3))
  let n = zeta(1)
  let a = alpha()
  let unit = shapes::area(shapes::unit)
  io::println(\"{area} {n} {a} {unit}\")
}

test \"a private type\" {
  assert shapes::area(shapes::square(2)) == 4
}
";

const SHAPES: &str = "//! Shapes.

type Side {
  Short(Int),
  Long(Int),
}

/// A shape.
pub type Shape {
  Square(Int),
  Nothing,
}

fn side_of(n: Int) -> Side {
  case {
    n < 10 => Short(n)
    _ => Long(n)
  }
}

/// A square.
pub fn square(side: Int) -> Shape {
  Square(side)
}

/// Its area.
pub fn area(shape: Shape) -> Int {
  case shape {
    Square(side) => case side_of(side) {
      Short(n) => n * n
      Long(n) => n * n
    }
    Nothing => 0
  }
}

/// The unit square.
pub const unit: Shape = Square(1)

test \"a side\" {
  assert side_of(20) == Long(20)
}
";

/// The package that uses std first. It loads what `app` does of std.
const FIRST: &str = "//! First.

import std::io

fn main() {
  let n = 1
  io::println(\"{n}\")
}

test \"one\" {
  assert 1 == 1
}
";

/// Writes the package `app` into `dir`.
fn package(dir: &Path) -> PathBuf {
    let root = dir.join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    for (file, text) in [
        ("cheby.toml", "name = \"app\"\nversion = \"0.1.0\"\n"),
        ("src/main.cheby", MAIN),
        ("src/shapes.cheby", SHAPES),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    root
}

/// One `cheby` command's output, its phases and its cache log.
struct Ran {
    out: RunOutput,
    phases: String,
    log: Vec<String>,
}

/// `cheby <args>` in `dir` on `cache`, with the unwind pass off when `off`
/// is set: a setting of every code key that changes no check (D-742, D-958).
fn cheby(dir: &Path, args: &[&str], cache: &Path, off: bool) -> Ran {
    let (log, phases) = (cache.with_extension("log"), cache.with_extension("phases"));
    let mut cmd = Command::new(CHEBY);
    cmd.arg("--color=never")
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env(CACHE_ENV, cache)
        .env("CHEBY_CACHE_LOG", &log)
        .env("CHEBY_PHASES", &phases)
        .env_remove("CHEBY_DUMP_DIR")
        .env_remove("CHEBY_RC")
        .env_remove("CHEBY_UNWIND_EDGES");
    if off {
        cmd.env("CHEBY_UNWIND_EDGES", "off");
    }
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(
        out.status,
        Some(0),
        "{args:?}: {}{}",
        out.stdout,
        out.stderr
    );
    Ran {
        out,
        phases: std::fs::read_to_string(phases).unwrap(),
        log: std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect(),
    }
}

/// Runs `args` cold, then warm with other settings, and compares them. The
/// time that `cheby test` prints is cut.
fn compare(args: &[&str]) {
    let tmp = FreshDir::create("cheby-second-check").unwrap();
    let dir = package(tmp.path());
    let cache = tmp.path().join("cache");
    // Std's records for the other settings, from another package.
    let first = tmp.path().join("first");
    std::fs::create_dir_all(first.join("src")).unwrap();
    std::fs::write(
        first.join("cheby.toml"),
        "name = \"first\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(first.join("src/main.cheby"), FIRST).unwrap();
    cheby(&first, args, &cache, true);
    cheby(&dir, args, &cache, false);
    let warm = cheby(&dir, args, &cache, true);
    let cold = cheby(&dir, args, &tmp.path().join("other"), true);
    let text = |ran: &Ran| {
        ran.out
            .stdout
            .lines()
            .filter(|line| !line.contains(" ms") && !line.contains(" s)"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(text(&warm), text(&cold), "{args:?}");
    assert_eq!(warm.out.stderr, cold.out.stderr, "{args:?}");
    let parses: Vec<&String> = warm.log.iter().filter(|l| l.starts_with("parse")).collect();
    assert_eq!(
        parses,
        ["parse app", "parse app::shapes"],
        "{args:?}: {:?}",
        warm.log
    );
    assert!(!warm.phases.contains("\nrestart "), "{}", warm.phases);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
)]
fn second_check_run() {
    compare(&["run"]);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
)]
fn second_check_test() {
    compare(&["test"]);
}

#[test]
#[cfg_attr(windows, ignore = "builds executables; Windows support is M6 (D-545)")]
fn second_check_build() {
    compare(&["build", "-o", "out/app"]);
}
