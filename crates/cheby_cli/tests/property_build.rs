//! `cheby build` of properties whose cases spawn fibers and race timers
//! (D-1832, D-2029, D-2045, wave 2's review finding 18): the executable
//! runs the controlled cases as `cheby run` does, so it finds, shrinks and
//! reports the same case with the same world lines and the same token, on
//! the same streams and with the same status (D-1025).
//!
//! Every test links against the runtime archive next to `cheby`
//! (`target/<profile>/libcheby_rt_exe.a`), which `cargo xtask test` builds
//! first (D-929, D-1950). Every `cheby` gets a fresh `CHEBY_CACHE` of its
//! own (D-1128), and every build writes with `-o` into a temporary
//! directory, so no test writes into the repository.

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// A package `name` in `dir` with `src/main.cheby` holding `main`, whose
/// manifest declares `capabilities`, a TOML list (D-2637).
fn package(dir: &Path, name: &str, capabilities: &str, main: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        format!("name = \"{name}\"\nversion = \"0.1.0\"\ncapabilities = {capabilities}\n"),
    )
    .unwrap();
    std::fs::write(root.join("src/main.cheby"), main).unwrap();
    root
}

/// A fresh build cache (D-1128), never a kept one.
fn fresh_cache() -> HarnessCache {
    HarnessCache::create_with("cli-property-build", None).unwrap()
}

/// `cheby <args>` in `dir` with a fresh cache.
fn cheby(dir: &Path, args: &[&str]) -> RunOutput {
    let cache = fresh_cache();
    let mut cmd = Command::new(CHEBY);
    cmd.args(args).current_dir(dir).env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// Builds the package `main` as `name` under `tmp`, runs the executable in
/// the package's directory and runs `cheby run` there, and asserts that
/// both end alike: the status, standard output and standard error, after
/// the build's standard error (D-1025). Gives back the run's output.
fn same_as_run(tmp: &Path, name: &str, capabilities: &str, main: &str) -> RunOutput {
    let root = package(tmp, name, capabilities, main);
    let exe = tmp.join("exe").join(name);
    let build = cheby(&root, &["build", "-o", exe.to_str().unwrap()]);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    assert_eq!(build.stdout, "");
    let ran = process::run(
        {
            let mut cmd = Command::new(&exe);
            cmd.current_dir(&root).env("NO_COLOR", "1");
            cmd
        },
        None,
        TIMEOUT,
    )
    .unwrap();
    let run = cheby(&root, &["run"]);
    assert_eq!(ran.status, run.status, "{}\n{}", ran.stderr, run.stderr);
    assert_eq!(ran.stdout, run.stdout);
    assert_eq!(format!("{}{}", build.stderr, ran.stderr), run.stderr);
    run
}

/// Two spawned fibers that each add 1 to a count by reading it and writing
/// it back lose an update on some schedule.
const LOST_UPDATE: &str = "//! Two fibers of a case lose an update.\n\n\
import std::channel\nimport std::fiber\nimport std::property\n\n\
/// Reads the count and then writes it back plus one.\n\
fn add(tx: channel::Sender<Int>, rx: channel::Receiver<Int>) {\n  \
let assert Ok(seen) = channel::receive(rx)\n  \
let assert Ok(_) = channel::send(tx, seen)\n  \
let assert Ok(_) = channel::receive(rx)\n  \
let assert Ok(_) = channel::send(tx, seen + 1)\n}\n\n\
fn main() {\n  use <- property::check()\n  \
let (tx, rx) = channel::new::<Int>(1)\n  \
let assert Ok(_) = channel::send(tx, 0)\n  \
let assert Ok(_) = fiber::scope(fn(s) {\n    \
let first = fiber::spawn(s, fn() { add(tx, rx) })\n    \
let second = fiber::spawn(s, fn() { add(tx, rx) })\n    \
fiber::join(first)\n    fiber::join(second)\n  })\n  \
let assert Ok(count) = channel::receive(rx)\n  assert count == 2\n}\n";

/// A receive under a timeout of a second, against a spawned fiber that
/// sends at once, inside `property::with_timer_races`; then the same
/// property without the wrapper, which passes.
const TIMER_RACE: &str = "//! A timeout that beats a sender only by a race.\n\n\
import std::channel\nimport std::duration\nimport std::fiber\nimport std::io\n\
import std::property\n\n\
/// Whether a receive under a timeout takes the value a fiber sends.\n\
fn received() -> Bool {\n  let (tx, rx) = channel::new::<Int>(1)\n  \
let assert Ok(outcome) = fiber::scope(fn(s) {\n    \
let _ = fiber::spawn(s, fn() { channel::send(tx, 1) })\n    \
fiber::timeout(duration::seconds(1), fn() { channel::receive(rx) })\n  })\n  \
outcome == Ok(Ok(1))\n}\n\n\
fn main() {\n  property::check(fn() { assert received() })\n  \
io::println(\"without the wrapper the property passes\")\n  \
use <- property::with_timer_races()\n  \
property::check(fn() { assert received() })\n}\n";

/// The report of a case whose fibers lose an update has its one switch
/// line and its token, in the executable as under `cheby run`.
#[test]
#[cfg_attr(windows, ignore = "executables on Windows are M6 (D-935)")]
fn property_build_finds_a_lost_update_as_run_does() {
    let tmp = FreshDir::create("cheby-property-build-race").unwrap();
    let run = same_as_run(tmp.path(), "lost_update", "[]", LOST_UPDATE);
    assert_eq!(run.status, Some(101), "{}", run.stderr);
    let switches: Vec<&str> = run
        .stderr
        .lines()
        .filter(|line| line.starts_with("  switch at src/main.cheby:"))
        .collect();
    assert_eq!(switches.len(), 1, "{}", run.stderr);
    assert!(
        switches[0].contains(" in channel::send: fiber 3 acts (spawned at src/main.cheby:"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("\nseed: 0  replay: "), "{}", run.stderr);
}

/// A timeout that beats a sender only under `with_timer_races` is found
/// and reported by its early firing, in the executable as under `cheby
/// run`, and the same property without the wrapper passes in both.
#[test]
#[cfg_attr(windows, ignore = "executables on Windows are M6 (D-935)")]
fn property_build_finds_a_timer_race_as_run_does() {
    let tmp = FreshDir::create("cheby-property-build-timer").unwrap();
    let run = same_as_run(tmp.path(), "timer_race", "[]", TIMER_RACE);
    assert_eq!(run.status, Some(101), "{}", run.stderr);
    assert_eq!(run.stdout, "without the wrapper the property passes\n");
    assert!(
        run.stderr
            .contains("\n  timer of fiber::timeout fired early at src/main.cheby:"),
        "{}",
        run.stderr
    );
}

/// A read under a timeout of half a second, against a write whose piece
/// `property::with_network_faults` may delay by up to 60 s of the case's
/// clock; the same property without the wrapper passes first.
const NETWORK_DELAY: &str = "//! A reader that gives up after half a second.\n\n\
import std::bytes\nimport std::duration\nimport std::fiber\nimport std::io\n\
import std::net\nimport std::property\n\n\
/// Sends a greeting and reads it within half a second; a reset is no failure.\n\
fn greet(listener: net::Listener, client: net::Connection) {\n  \
let assert Ok(server) = net::accept(listener)\n  \
case net::write_bytes(client, bytes::from_string(\"hi\")) {\n    \
Ok(Nil) => {\n      \
let read = fiber::timeout(duration::milliseconds(500), fn() { net::read_bytes(server, 1024) })\n      \
let assert Ok(_) = read\n    }\n    Err(_) => Nil\n  }\n}\n\n\
/// One greeting over a new connection; a refusal is no failure.\n\
fn greeting() {\n  let assert Ok(listener) = net::listen(\"127.0.0.1\", 0)\n  \
case net::connect(\"127.0.0.1\", net::local_port(listener)) {\n    \
Ok(client) => greet(listener, client)\n    Err(_) => Nil\n  }\n}\n\n\
fn main() {\n  property::check(greeting)\n  \
io::println(\"without the wrapper the property passes\")\n  \
use <- property::with_network_faults()\n  property::check(greeting)\n}\n";

/// D-1025, D-2220: a delay of the simulated network that beats a timeout
/// is found, shrunk and reported by its `delay` line, in the executable as
/// under `cheby run`: the delay's timer is a timer of the case in both, and
/// the same property without `with_network_faults` passes in both.
#[test]
#[cfg_attr(windows, ignore = "executables on Windows are M6 (D-935)")]
fn property_build_finds_a_network_delay_as_run_does() {
    let tmp = FreshDir::create("cheby-property-build-network").unwrap();
    let run = same_as_run(
        tmp.path(),
        "network_delay",
        r#"["net-connect", "net-listen"]"#,
        NETWORK_DELAY,
    );
    assert_eq!(run.status, Some(101), "{}", run.stderr);
    assert_eq!(run.stdout, "without the wrapper the property passes\n");
    assert!(
        run.stderr.contains(
            "\n  delay at src/main.cheby:13:8 in net::write_bytes: piece 1 arrives after 1s\n"
        ),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("\nseed: 0  replay: "), "{}", run.stderr);
}
