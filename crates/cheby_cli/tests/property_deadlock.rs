//! A property whose case deadlocks under `cheby test` end to end (D-1838,
//! D-2049, D-1829, D-2047): real `cheby test` processes on fresh packages.
//! The case's deadlock fails the property, which shrinks it and writes an
//! entry into `cheby.failures`; the next run replays the entry first, and
//! its case deadlocks again with the same lines and the same token, while
//! the other tests of the package run on. An entry whose case recorded a
//! world choice names `native` (D-2047).
//!
//! Every package's commands share the harness's build cache (D-1144,
//! D-1554).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// The failure file's name, next to `cheby.toml`.
const FILE: &str = "cheby.failures";

/// The comment line the writer puts at the top of a new file (D-1975).
const COMMENT: &str = "# Failing cases of property tests. cheby test runs them first.\n";

/// A package `app` in a fresh directory, with `main` as its root module.
struct Package {
    dir: FreshDir,
    cache: HarnessCache,
}

impl Package {
    fn new(main: &str) -> Self {
        let package = Self {
            dir: FreshDir::create("cli-property-deadlock").unwrap(),
            cache: HarnessCache::create("cli-property-deadlock").unwrap(),
        };
        std::fs::create_dir_all(package.root().join("src")).unwrap();
        package.write("cheby.toml", "name = \"app\"\nversion = \"0.1.0\"\n");
        package.write("src/main.cheby", main);
        package
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.root().join(path), text).unwrap();
    }

    /// The bytes of `cheby.failures` as text, or `None` when there is none.
    fn failures(&self) -> Option<String> {
        std::fs::read(self.root().join(FILE))
            .ok()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    /// `cheby test` with `args` in the package.
    fn test(&self, args: &[&str]) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["--color=never", "test"])
            .args(args)
            .current_dir(self.root())
            .env("NO_COLOR", "1")
            .env_remove("CHEBY_DUMP_DIR")
            .env_remove("CHEBY_PHASES");
        self.cache.apply(&mut cmd);
        process::run(cmd, None, TIMEOUT).unwrap()
    }
}

/// A property whose cases deadlock from 5 on, on the body's fiber alone,
/// and a test beside it that passes.
const DEADLOCKS: &str = "//! A property whose cases deadlock from 5 on, and a test beside it.

import std::channel
import std::gen
import std::property

test \"deadlocks\" {
  use n <- property::for_all(gen::int_between(0, 9))
  let (tx, rx) = channel::new::<Int>(0)
  case n < 5 {
    True => Nil
    False => {
      let _ = channel::receive(rx)
      Nil
    }
  }
  let _ = channel::send_now(tx, n)
}

test \"runs on\" {
  assert 1 + 1 == 2
}
";

/// A property whose cases deadlock from 5 on between the body, at the end
/// of its scope, and a fiber of the scope, after a `yield_now` that
/// records a world choice (D-2033), and a test beside it that passes.
const FIBERS: &str =
    "//! A property whose cases deadlock in a scope from 5 on, with a world choice at a yield.

import std::channel
import std::fiber
import std::gen
import std::property

test \"fibers deadlock\" {
  use n <- property::for_all(gen::int_between(0, 9))
  let (tx, rx) = channel::new::<Int>(0)
  let outcome = fiber::scope(fn(owner) {
    let _ = fiber::spawn(owner, fn() {
      case n < 5 {
        True => Ok(0)
        False => channel::receive(rx)
      }
    })
    fiber::yield_now()
  })
  let _ = channel::send_now(tx, n)
  let _ = outcome
}

test \"runs on\" {
  assert 1 + 1 == 2
}
";

/// The report block of test `name` in `stdout`, up to the next blank line.
fn block<'a>(stdout: &'a str, name: &str) -> &'a str {
    let head = format!("---- app \"{name}\" ----\n");
    assert!(stdout.contains(&head), "no report of {name}:\n{stdout}");
    let (_, rest) = stdout.split_once(head.as_str()).unwrap();
    rest.split_once("\n\n").map_or(rest, |(block, _)| block)
}

/// The token on the `seed: … replay: …` line of a report.
fn token_of(report: &str) -> String {
    report
        .lines()
        .find_map(|line| line.split_once("  replay: "))
        .map(|(_, token)| token.to_owned())
        .unwrap()
}

/// The lines of a report from `all fibers are blocked` to the seed's line.
fn deadlock_of(report: &str) -> Vec<&str> {
    report
        .lines()
        .skip_while(|line| *line != "all fibers are blocked")
        .take_while(|line| !line.starts_with("seed: "))
        .collect()
}

/// What a run must show beside the failing property: the other test
/// passed, and the summary counts one of each.
fn ran_on(out: &RunOutput) {
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert!(
        out.stdout.contains("test app \"runs on\" ... ok\n"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout
            .contains("test result: FAILED. 1 passed; 1 failed; 0 filtered out"),
        "{}",
        out.stdout
    );
}

/// D-1838, D-2049, D-1829: the first run reports the shrunk case's
/// deadlock and writes its entry with its draw; the second replays the
/// entry before any generated case, and its case deadlocks again at the
/// same place with the same token. The other test passes both times, and
/// the file stays as written.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_deadlocking_property_writes_an_entry_whose_replay_deadlocks_again() {
    let package = Package::new(DEADLOCKS);
    let first = package.test(&[]);
    ran_on(&first);
    let report = block(&first.stdout, "deadlocks");
    assert!(report.starts_with("property failed after "), "{report}");
    let lines = [
        "all fibers are blocked",
        "  blocked in channel::receive at src/main.cheby:13:15",
    ];
    assert_eq!(deadlock_of(report), lines, "{report}");
    let token = token_of(report);
    let written = package.failures().unwrap();
    assert_eq!(
        written,
        format!("{COMMENT}\n[app \"deadlocks\" 1]\nreplay: {token}\ndraw: 5\n")
    );
    let second = package.test(&[]);
    ran_on(&second);
    let report = block(&second.stdout, "deadlocks");
    assert!(
        report.starts_with("property failed on a case of cheby.failures, shrunk in "),
        "{report}"
    );
    assert_eq!(deadlock_of(report), lines, "{report}");
    assert_eq!(token_of(report), token);
    assert_eq!(package.failures().unwrap(), written);
}

/// D-1838, D-2047, D-1992: a deadlock between fibers of the case keeps its
/// world in the entry, which names `native`, and the replay of the entry,
/// under another seed, deadlocks again with the same lines and token.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_deadlock_of_fibers_keeps_its_world_in_the_entry() {
    let package = Package::new(FIBERS);
    let first = package.test(&[]);
    ran_on(&first);
    let report = block(&first.stdout, "fibers deadlock");
    let lines = [
        "all fibers are blocked",
        "  blocked in fiber::scope at src/main.cheby:11:17",
        "  blocked in channel::receive at src/main.cheby:15:18",
    ];
    assert_eq!(deadlock_of(report), lines, "{report}");
    let token = token_of(report);
    let written = package.failures().unwrap();
    assert_eq!(
        written,
        format!("{COMMENT}\n[app \"fibers deadlock\" 1 native]\nreplay: {token}\ndraw: 5\n")
    );
    let second = package.test(&["--seed", "9"]);
    ran_on(&second);
    let report = block(&second.stdout, "fibers deadlock");
    assert!(
        report.starts_with("property failed on a case of cheby.failures, shrunk in "),
        "{report}"
    );
    assert_eq!(deadlock_of(report), lines, "{report}");
    assert_eq!(token_of(report), token);
    assert_eq!(package.failures().unwrap(), written);
}
