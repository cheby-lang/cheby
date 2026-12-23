//! Constants evaluated through the JS back end (D-2448, D-2455) give what
//! native evaluation gives.
//!
//! A compiler that cannot run native code, such as the playground's, evaluates
//! the constants of a JS build in a JS program of their own. `cheby` does so
//! on Node when `CHEBY_CONST_EVAL=js` is set. Each package here is built for
//! `js` and run both ways, each with a cache of its own, and standard output,
//! standard error and the exit status must be equal. So must what `cheby
//! check` prints, which evaluates every constant (D-534, D-2458). The packages are some
//! examples with constants and small ones that hold each kind of value and
//! each failure of evaluation.
//!
//! A machine that has no `node` skips the test with a note.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::process;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// Examples whose constants are evaluated, and that read no input.
const EXAMPLES: [&str; 8] = [
    "006_game_of_life",
    "007_mandelbrot",
    "012_shapes",
    "017_generic_containers",
    "026_route_planner",
    "027_lru_cache",
    "028_money_and_rationals",
    "037_big_numbers",
];

/// A package of one module, by its name and source.
const PACKAGES: [(&str, &str); 7] = [
    ("values", VALUES),
    ("panic", PANIC),
    ("cycle", CYCLE),
    ("overflow", OVERFLOW),
    ("modules", MODULES),
    ("timeout", TIMEOUT),
    ("failures", FAILURES),
];

/// Constants that never end, by a loop and by tail calls that bounce
/// between two functions, under a short `time-limit` (D-2458), and one
/// that reads a constant that ran out of time.
const TIMEOUT: &str = r#"//! Constants that never end.

import std::io

const steps: Int = spin(0)

const both: Int = ping(0)

const reads: Int = steps + 1

fn spin(n: Int) -> Int {
  spin(n + 1)
}

fn ping(n: Int) -> Int {
  pong(n + 1)
}

fn pong(n: Int) -> Int {
  ping(n - 1)
}

fn main() {
  io::println("${reads} ${both}")
}
"#;

/// Several constants that fail, each reported (D-2458).
const FAILURES: &str = r#"//! Constants that fail in different ways.

import std::io

const first: Int = 1 / zero()

const second: Int = later + 1

const later: Int = 2

const third: Int = panic as "the third"

fn zero() -> Int {
  0
}

fn main() {
  io::println("${first} ${second} ${third}")
}
"#;

const VALUES: &str = r#"//! Constants of many kinds.

import std::bytes
import std::io
import std::map

type Shape {
  Circle { radius: Float },
  Rect { w: Float, h: Float, name: String },
  Point,
}

type Pair<T> {
  first: T,
  second: T,
}

type Wide {
  a: I64,
  b: U64,
  c: I8,
  d: U32,
  e: F32,
  f: Bool,
}

const pi: Float = 3.141592653589793

const small: F32 = 1.5

const big: U64 = 18_000_000_000_000_000_000

const neg: I64 = -9_000_000_000_000_000_000

const shapes: List<Shape> = [Circle { radius: 1.5 }, Rect { w: 2.0, h: 3.0, name: "r" }, Point]

const pairs: Pair<Float> = Pair { first: 0.5, second: -0.0 }

const table: map::Map<String, Int> = map::from_list([("a", 1), ("b", 2), ("c", 3)])

const raw: bytes::Bytes = bytes::from_list([0x00, 0xff, 0x10])

const wide: Wide = Wide {
  a: -5,
  b: 18_000_000_000_000_000_000,
  c: -3,
  d: 4_000_000_000,
  e: 2.5,
  f: True,
}

const nested: Option<Result<(Int, String, Bool), Nil>> = Some(Ok((1, "x", False)))

const sum: Int = list_sum([1, 2, 3]) + derived

const derived: Int = 40

fn list_sum(xs: List<Int>) -> Int {
  case xs {
    [] => 0
    [x, ..rest] => x + list_sum(rest)
  }
}

fn main() {
  io::println("{pi} {small:?} {big} {neg}")
  io::println("{shapes:?}")
  io::println("{pairs:?}")
  let b = map::get(table, "b")
  io::println("{b:?} {table:?}")
  io::println("{raw:?}")
  io::println("{wide:?}")
  io::println("{nested:?}")
  io::println("{sum}")
}
"#;

const PANIC: &str = r#"//! A constant that panics.

import std::io

const bad: Int = boom(3)

fn boom(n: Int) -> Int {
  assert n > 5 as "n is {n}, too small"
  n
}

fn main() {
  io::println("{bad}")
}
"#;

const CYCLE: &str = r#"//! Constants that read each other.

import std::io

const a: Int = b + 1

const b: Int = a + 1

fn main() {
  io::println("{a}")
}
"#;

const OVERFLOW: &str = r#"//! A constant that overflows.

import std::io

const big: Int = 9_223_372_036_854_775_807 + 1

fn main() {
  io::println("{big}")
}
"#;

const MODULES: &str = r#"//! A constant that reads another module's.

import std::io

import modules::tables

const total: Int = tables::base * 2

fn main() {
  let names = tables::names
  io::println("{total} {names:?}")
}
"#;

const TABLES: &str = r#"//! Shared tables.

pub const base: Int = 21

pub const names: List<String> = ["x", "y"]
"#;

/// `cheby run --target js` in `dir`, evaluating constants natively or
/// through JS, with the cache `cache`.
fn run(dir: &Path, js: bool, cache: &Path) -> Result<String, String> {
    let check = cheby(dir, js, cache, &["check"])?;
    let run = cheby(dir, js, cache, &["run", "--target", "js"])?;
    Ok(format!("[check]\n{check}\n[run]\n{run}"))
}

/// What `cheby args…` prints in `dir`, with the constants evaluated through
/// the JS back end when `js`.
fn cheby(dir: &Path, js: bool, cache: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(CHEBY);
    cmd.args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("CHEBY_CACHE", cache)
        .env("CHEBY_CONST_EVAL", if js { "js" } else { "native" })
        .env("TMPDIR", Path::new(TMP));
    let timeout = process::scaled_timeout(Duration::from_secs(120))?;
    let out = process::run(cmd, None, timeout)?;
    Ok(format!(
        "{}\n[stderr]\n{}\n[{}]",
        out.stdout,
        out.stderr,
        out.describe_status()
    ))
}

/// Copies the package at `from` to `to`, so that its build leaves no
/// file in the repository.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        let Some(name) = path.file_name() else {
            continue;
        };
        let target = to.join(name);
        if path.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Writes the package `name` of [`PACKAGES`] under `root`.
fn write(root: &Path, name: &str, main: &str) -> io::Result<PathBuf> {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src"))?;
    let limits = if name == "timeout" {
        "\n[const-eval]\ntime-limit = \"300ms\"\n"
    } else {
        ""
    };
    std::fs::write(
        dir.join("cheby.toml"),
        format!("name = \"{name}\"\nversion = \"0.1.0\"\n{limits}"),
    )?;
    std::fs::write(dir.join("src/main.cheby"), main)?;
    if name == "modules" {
        std::fs::write(dir.join("src/tables.cheby"), TABLES)?;
    }
    Ok(dir)
}

fn has_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// The constants are really evaluated on the JS host: with no `node` on
/// `PATH` that way fails, and native evaluation needs no host.
// @decisions: D-2448
#[test]
#[cfg_attr(
    windows,
    ignore = "evaluates constants with JIT-compiled code; Windows support is M6 (D-545)"
)]
fn js_consteval_runs_on_the_host() {
    let root = Path::new(TMP).join("js_consteval_host");
    let _ = std::fs::remove_dir_all(&root);
    let dir = write(&root, "values", VALUES).unwrap();
    let empty = root.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let check = |js: bool| {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["build", "--target", "js"])
            .current_dir(&dir)
            .env("NO_COLOR", "1")
            .env("PATH", &empty)
            .env("CHEBY_CACHE", root.join(format!("cache-{js}")))
            .env("CHEBY_CONST_EVAL", if js { "js" } else { "native" })
            .env("TMPDIR", Path::new(TMP));
        process::run(cmd, None, Duration::from_secs(120)).unwrap()
    };
    let native = check(false);
    assert_eq!(native.status, Some(0), "{}", native.stderr);
    let js = check(true);
    assert_ne!(js.status, Some(0));
    assert!(
        js.stderr
            .contains("the constants could not be evaluated through the JS back end: "),
        "{}",
        js.stderr
    );
}

// @decisions: D-2448
#[test]
#[cfg_attr(
    windows,
    ignore = "evaluates constants with JIT-compiled code; Windows support is M6 (D-545)"
)]
fn js_consteval_agrees_with_native() {
    if !has_node() {
        println!("skipped: no `node`");
        return;
    }
    let root = Path::new(TMP).join("js_consteval");
    let _ = std::fs::remove_dir_all(&root);
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
    let mut dirs = Vec::new();
    for name in EXAMPLES {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        copy(&examples.join(name), &dir).unwrap();
        dirs.push(dir);
    }
    for (name, main) in PACKAGES {
        dirs.push(write(&root, name, main).unwrap());
    }
    let mut failures = String::new();
    for dir in &dirs {
        let native = run(dir, false, &root.join("cache-native")).unwrap();
        let js = run(dir, true, &root.join("cache-js")).unwrap();
        if native != js {
            let _ = write!(
                failures,
                "{}:\n--- native\n{native}\n--- js\n{js}\n\n",
                dir.display()
            );
        }
    }
    assert!(failures.is_empty(), "{failures}");
}
