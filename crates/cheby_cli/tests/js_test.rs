//! `cheby test --target js` end to end (D-2260, D-2262): real `cheby` and
//! host processes on fresh packages. `CHEBY_JS_HOST` chooses the host, and
//! without it the tests need `node`: on a machine that has none they say so
//! and pass.
#![cfg(not(windows))]
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// A package `app` in a fresh directory, and the host of its tests.
struct Package {
    dir: FreshDir,
    cache: HarnessCache,
    host: JsHost,
}

impl Package {
    /// The package with `files`, or `None` on a machine without the host.
    fn new(files: &[(&str, &str)]) -> Option<Self> {
        let host = match JsHost::from_env().unwrap() {
            Ok(host) => host,
            Err(reason) => {
                eprintln!("skipped: {reason}");
                return None;
            }
        };
        let package = Self {
            dir: FreshDir::create("cli-js-test").unwrap(),
            cache: HarnessCache::create("cli-js-test").unwrap(),
            host,
        };
        std::fs::create_dir_all(package.dir.path().join("src")).unwrap();
        package.write("cheby.toml", "name = \"app\"\nversion = \"0.1.0\"\n");
        for (path, text) in files {
            package.write(path, text);
        }
        Some(package)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(path)).unwrap()
    }

    /// `cheby test` on native.
    fn native(&self, args: &[&str]) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["--color=never", "test"])
            .args(args)
            .current_dir(self.dir.path())
            .env("NO_COLOR", "1");
        self.cache.apply(&mut cmd);
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    /// `cheby test --target js` on the host.
    fn js(&self, args: &[&str]) -> RunOutput {
        self.native(&[&self.host.flags(), args].concat())
    }
}

/// Two modules with passing and failing tests that print.
const REPORT: [(&str, &str); 2] = [
    (
        "src/main.cheby",
        "import std::fiber
import std::io

test \"prints and passes\" {
  io::println(\"a line\")
  io::eprintln(\"an error line\")
  io::print(\"a part\")
}

test \"fails\" {
  assert 1 + 1 == 3
}

test \"gives an Err\" {
  Err(\"bad\")
}

@target(native)
test \"only on native\" {
  assert 1 == 1
}

test \"is deadlocked\" {
  let (tx, rx) = channel::new::<Int>(1)
  let _ = channel::receive(rx)
  let _ = channel::send(tx, 1)
  fiber::yield_now()
}
",
    ),
    (
        "src/other.cheby",
        "test \"of another module\" {
  assert 2 * 2 == 4
}
",
    ),
];

/// The report is native's, at every number of host processes, as text and as
/// JSON.
#[test]
fn the_report_is_that_of_native() {
    let Some(package) = Package::new(&REPORT) else {
        return;
    };
    package.write(
        "src/main.cheby",
        &REPORT[0]
            .1
            .replacen(
                "import std::fiber",
                "import std::channel\nimport std::fiber",
                1,
            )
            .replace(
                "@target(native)\ntest \"only on native\" {\n  assert 1 == 1\n}\n\n",
                "",
            ),
    );
    for args in [
        &["--jobs", "1"][..],
        &["--jobs", "4"],
        &["--format", "json"],
        &["--module", "app::other"],
        &["fails"],
    ] {
        let (native, js) = (package.native(args), package.js(args));
        assert_eq!(js.stdout, native.stdout, "{args:?}");
        assert_eq!(js.stderr, native.stderr, "{args:?}");
        assert_eq!(js.status, native.status, "{args:?}");
    }
}

/// A test that exists only on `native` is neither run nor counted (D-2261).
#[test]
fn the_tests_of_js_are_selected() {
    let Some(package) = Package::new(&[(
        "src/main.cheby",
        "@target(native)
test \"only on native\" {
  assert 1 == 2
}

test \"on both\" {
  assert 1 == 1
}
",
    )]) else {
        return;
    };
    let out = package.js(&[]);
    assert_eq!(
        out.stdout,
        "test app \"on both\" ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 filtered out\n"
    );
    assert_eq!(out.status, Some(0), "{}", out.stderr);
}

/// A package with only the target `js` needs no `--target` (D-2261).
#[test]
fn a_package_of_js_runs_there_without_the_flag() {
    let Some(package) = Package::new(&[
        (
            "cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"js\"]\ncapabilities = [\"foreign\"]\n",
        ),
        (
            "src/main.cheby",
            "@external(js, \"./one.mjs\", \"one\")
fn one() -> Int

test \"calls JavaScript\" {
  assert one() == 1
}
",
        ),
        ("src/one.mjs", "export const one = () => 1;\n"),
    ]) else {
        return;
    };
    let out = package.native(&["--host", package.host.name()]);
    assert_eq!(out.status, Some(0), "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("1 passed"), "{}", out.stdout);
}

/// A host that ends fails the test that it ran, and a new one takes the tests
/// it had left. What foreign code writes itself is the output of its test.
#[test]
fn a_host_that_ends_fails_its_test() {
    let Some(package) = Package::new(&[
        (
            "cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [\"foreign\"]\n",
        ),
        (
            "src/main.cheby",
            "import std::io

@external(js, \"./host.mjs\", \"quit\")
fn quit() -> Nil

@external(js, \"./host.mjs\", \"raw\")
fn raw() -> Nil

@external(js, \"./host.mjs\", \"linger\")
fn linger() -> Nil

@target(js)
test \"ends the host\" {
  io::println(\"before\")
  quit()
}

@target(js)
test \"writes by itself\" {
  io::println(\"a\")
  raw()
  io::println(\"b\")
}

@target(js)
test \"leaves a timer\" {
  linger()
}

test \"runs after them\" {
  assert 1 == 1
}
",
        ),
        (
            "src/host.mjs",
            "export const quit = () => process.exit(7);
export const raw = () => {
  process.stdout.write(\"raw\\n\");
  console.log(\"logged\", 1);
};
export const linger = () => {
  setInterval(() => {}, 1000);
};
",
        ),
    ]) else {
        return;
    };
    let out = package.js(&[]);
    assert_eq!(
        out.stdout,
        "before
test app \"ends the host\" ... FAILED
a
raw
logged 1
b
test app \"writes by itself\" ... ok
test app \"leaves a timer\" ... ok
test app \"runs after them\" ... ok

---- app \"ends the host\" ----
the JavaScript host ended with status 7

test result: FAILED. 3 passed; 1 failed; 0 filtered out
"
    );
    assert_eq!(out.status, Some(1), "{}", out.stderr);
}

/// The hosts end with the `cheby` that started them, also when it is killed
/// and their tests compute or wait.
#[test]
fn the_hosts_end_with_a_killed_cheby() {
    let module = |name: &str| {
        format!(
            "@external(js, \"./host.mjs\", \"{name}\")
fn {name}() -> Nil

@target(js)
test \"{name}\" {{
  {name}()
}}
"
        )
    };
    let (computes, waits) = (module("computes"), module("waits"));
    let Some(package) = Package::new(&[
        (
            "cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [\"foreign\"]\n",
        ),
        ("src/main.cheby", &computes),
        (
            "src/other.cheby",
            &waits.replacen("@external", "@async\n@external", 1),
        ),
        (
            "src/host.mjs",
            "import { renameSync, writeFileSync } from \"node:fs\";
const started = (name) => {
  writeFileSync(`${name}.new`, String(process.pid));
  renameSync(`${name}.new`, `${name}.pid`);
};
export const computes = () => {
  started(\"computes\");
  for (;;);
};
export const waits = () => {
  started(\"waits\");
  return new Promise((resolve) => setTimeout(resolve, 1e8));
};
",
        ),
    ]) else {
        return;
    };
    let mut cmd = Command::new(CHEBY);
    cmd.args(["--color=never", "test", "--jobs", "2"])
        .args(package.host.flags())
        .current_dir(package.dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    package.cache.apply(&mut cmd);
    let mut cheby = cmd.spawn().unwrap();
    let path = |name: &str| package.dir.path().join(format!("{name}.pid"));
    let started = until(|| path("computes").exists() && path("waits").exists());
    cheby.kill().unwrap();
    cheby.wait().unwrap();
    assert!(started, "the tests did not start");
    let pids = ["computes", "waits"].map(|name| package.read(&format!("{name}.pid")));
    let ended = until(|| !pids.iter().any(|pid| is_running(pid)));
    for pid in &pids {
        let _ = Command::new("kill").args(["-9", pid]).output();
    }
    assert!(ended, "a host outlived `cheby`");
}

/// Waits for `done`, and says whether it came in time.
fn until(done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > Duration::from_secs(60) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Whether the process is there and has not ended: one that nobody has
/// waited for yet has the state `Z`.
fn is_running(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    !matches!(state.trim().chars().next(), None | Some('Z'))
}

/// A failing case with a schedule is kept for the target that found it, and
/// the other target leaves it alone (D-2047, D-1835).
#[test]
fn a_failing_schedule_belongs_to_js() {
    const RACE: &str = "import std::channel
import std::fiber
import std::property

test \"two fibers send in order\" {
  use <- property::check()
  let (tx, rx) = channel::new::<Int>(2)
  let _ = fiber::scope(fn(s) {
    let _ = fiber::spawn(s, fn() { channel::send(tx, 1) })
    let _ = fiber::spawn(s, fn() { channel::send(tx, 2) })
  })
  assert channel::receive(rx) == Ok(1)
}
";
    let Some(package) = Package::new(&[("src/main.cheby", RACE)]) else {
        return;
    };
    let first = package.js(&[]);
    assert_eq!(first.status, Some(1), "{}{}", first.stdout, first.stderr);
    let file = package.read("cheby.failures");
    assert!(file.contains("js"), "{file}");
    let again = package.js(&[]);
    assert!(
        again
            .stdout
            .contains("property failed on a case of cheby.failures"),
        "{}",
        again.stdout
    );
    assert_eq!(package.read("cheby.failures"), file);
    // A test that starts no property leaves its entries stale, and only the
    // target of an entry judges it.
    package.write(
        "src/main.cheby",
        "test \"two fibers send in order\" {\n  assert 1 == 1\n}\n",
    );
    let native = package.native(&["--prune-failures"]);
    assert_eq!(native.status, Some(0), "{}{}", native.stdout, native.stderr);
    assert_eq!(package.read("cheby.failures"), file);
    let js = package.js(&["--prune-failures"]);
    assert_eq!(js.status, Some(0), "{}{}", js.stdout, js.stderr);
    let left = std::fs::read_to_string(package.dir.path().join("cheby.failures"));
    assert!(!left.is_ok_and(|text| text.contains("two fibers")));
}

/// Flags that do not go together are tool errors.
#[test]
fn flags_of_the_other_target_are_errors() {
    let Some(package) = Package::new(&[("src/main.cheby", "test \"t\" {\n  assert 1 == 1\n}\n")])
    else {
        return;
    };
    let host = package.native(&["--host", "node"]);
    assert_eq!(host.stderr, "error: `--host` needs `--target js`\n");
    let reuse = package.js(&["--reuse-report"]);
    assert!(
        reuse
            .stderr
            .starts_with("error: `--reuse-report` needs the `native` target"),
        "{}",
        reuse.stderr
    );
}
