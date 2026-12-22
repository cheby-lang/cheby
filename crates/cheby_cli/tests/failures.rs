//! The failure file of property tests end to end (D-1828, D-1829,
//! D-1973 to D-1976, ADR-0084): real `cheby test` processes on fresh
//! packages, each with a `cheby.failures` that the test writes, reads and
//! edits by hand.
//!
//! The tests pin what a user sees: the file a first failing run writes,
//! the report of a run that replays it, the stale notes after the summary,
//! `--prune-failures`, `--no-failure-file`, a file that does not parse, a
//! file that cannot be written, the comments a rewrite keeps, the hash
//! seed of a case, `--seed random`, the strict replay of entries (D-1963,
//! D-1989, D-1994, D-1995) and the commands of a machine, those of
//! `run_parallel`'s prefix and lists included (D-2196), whose entry passes
//! its replay once the system is fixed (D-2206).
//!
//! Some tests edit a token's choices. A token is a version byte, a target
//! byte, the drawn choices and the world's choices, each sequence a count
//! and its numbers, all as LEB128 numbers in URL-safe base64 without
//! padding (D-1987). The encoding is not promised (D-1808); when it
//! changes, [`numbers`] and [`token`] follow it. The drawn sequence of a
//! case starts with its two seeds (D-1961), so the choice of
//! `gen::int_between(0, 9)` is the third.
//!
//! Every package's commands share the harness's build cache (D-1144,
//! D-1554).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

/// The file's name, next to `cheby.toml`.
const FILE: &str = "cheby.failures";

/// The comment line the writer puts at the top of a file that has none
/// (D-1975).
const COMMENT: &str = "# Failing cases of property tests. cheby test runs them first.\n";

/// A package `app` in a fresh directory, with `main` as its root module.
struct Package {
    dir: FreshDir,
    cache: HarnessCache,
}

impl Package {
    fn new(main: &str) -> Self {
        let package = Self {
            dir: FreshDir::create("cli-failures").unwrap(),
            cache: HarnessCache::create("cli-failures").unwrap(),
        };
        std::fs::create_dir_all(package.root().join("src")).unwrap();
        package.write("cheby.toml", "name = \"app\"\nversion = \"0.1.0\"\n");
        package.main(main);
        package
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.root().join(path), text).unwrap();
    }

    /// Sets the root module's source.
    fn main(&self, text: &str) {
        self.write("src/main.cheby", text);
    }

    /// Writes `cheby.failures`.
    fn set_failures(&self, text: &str) {
        self.write(FILE, text);
    }

    /// The bytes of `cheby.failures` as text, or `None` when there is none.
    fn failures(&self) -> Option<String> {
        std::fs::read(self.root().join(FILE))
            .ok()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    /// `cheby test` with `args` in the package.
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["--color=never", "test"])
            .args(args)
            .current_dir(self.root())
            .env("NO_COLOR", "1")
            .env_remove("CHEBY_DUMP_DIR")
            .env_remove("CHEBY_PHASES");
        self.cache.apply(&mut cmd);
        cmd
    }

    fn test(&self, args: &[&str]) -> RunOutput {
        process::run(self.command(args), None, TIMEOUT).unwrap()
    }

    /// `cheby test` with `args`, standard output and standard error into one
    /// file, so the text keeps the order of their writes: the status and
    /// the text. A run past [`TIMEOUT`] is killed and has no status.
    fn merged(&self, args: &[&str]) -> (Option<i32>, String) {
        let out = FreshDir::create("cli-failures-merged").unwrap();
        let path = out.path().join("out");
        let file = std::fs::File::create(&path).unwrap();
        let mut cmd = self.command(args);
        process::clear_inherited(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file);
        let mut child = cmd.spawn().unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if start.elapsed() > TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        (status, std::fs::read_to_string(&path).unwrap())
    }

    /// Removes `cheby.failures`.
    fn remove_failures(&self) {
        std::fs::remove_file(self.root().join(FILE)).unwrap();
    }
}

/// A property that fails for 5 and above, so it shrinks to 5.
const FAILS: &str = "//! A property that fails.

import std::gen
import std::property

test \"fails\" {
  use n <- property::for_all(gen::int_between(0, 9))
  assert n < 5
}
";

/// `FAILS` with a fiber spawned and joined in each case, so that the case
/// records a world choice at the join (D-2047).
const FAILS_IN_A_FIBER: &str = "//! A property that fails, with a fiber in each case.

import std::fiber
import std::gen
import std::property

test \"fails\" {
  use n <- property::for_all(gen::int_between(0, 9))
  let assert Ok(doubled) = fiber::scope(fn(owner) {
    let child = fiber::spawn(owner, fn() { n * 2 })
    fiber::join(child)
  })
  assert doubled == n * 2
  assert n < 5
}
";

/// `FAILS` with a property that passes.
const PASSES: &str = "//! A property that passes.

import std::gen
import std::property

test \"fails\" {
  use n <- property::for_all(gen::int_between(0, 9))
  assert n <= 9
}
";

/// The token on the `seed: … replay: …` line of a report.
fn token_of(report: &str) -> String {
    report
        .lines()
        .find_map(|line| line.split_once("  replay: "))
        .map(|(_, token)| token.to_owned())
        .unwrap()
}

/// The values of the `draw at <place>: <value>` lines of a report, in order.
fn draws_of(report: &str) -> Vec<String> {
    report
        .lines()
        .filter_map(|line| line.strip_prefix("  draw at "))
        .filter_map(|rest| rest.rsplit_once(": "))
        .map(|(_, value)| value.to_owned())
        .collect()
}

/// A package whose `FAILS` ran once, and the token of its shrunk case.
fn failed_once() -> (Package, String) {
    let package = Package::new(FAILS);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let token = token_of(&out.stdout);
    (package, token)
}

/// The entry of `header` with `token` and a `draw:` line for each of
/// `draws`, after a blank line, as the writer writes it.
fn entry(header: &str, token: &str, draws: &[&str]) -> String {
    let mut out = format!("\n{header}\nreplay: {token}\n");
    for draw in draws {
        out.push_str("draw: ");
        out.push_str(draw);
        out.push('\n');
    }
    out
}

/// The `note: stale entry …` line of an entry (D-2004).
fn stale(header: &str, token: &str) -> String {
    format!("note: stale entry in cheby.failures: {header} replay: {token}\n")
}

/// The letters of a token, URL-safe base64 (D-1987).
const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// The LEB128 numbers of `token`: the version, the target, the count of
/// drawn choices and the choices, then the world's count and choices.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "bit counts below 16 and shifts below 64"
)]
fn numbers(token: &str) -> Vec<u64> {
    let mut octets = Vec::new();
    let (mut acc, mut bits) = (0u64, 0u32);
    for byte in token.bytes() {
        let value = LETTERS.iter().position(|&letter| letter == byte).unwrap();
        acc = (acc << 6) | u64::try_from(value).unwrap();
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            octets.push(u8::try_from((acc >> bits) & 0xff).unwrap());
        }
    }
    let mut numbers = Vec::new();
    let (mut n, mut shift) = (0u64, 0u32);
    for octet in octets {
        n |= u64::from(octet & 0x7f) << shift;
        if octet & 0x80 == 0 {
            numbers.push(n);
            (n, shift) = (0, 0);
        } else {
            shift += 7;
        }
    }
    numbers
}

/// The token of the LEB128 `numbers`, the inverse of [`numbers`].
#[expect(
    clippy::arithmetic_side_effects,
    reason = "bit counts below 16 and shifts below 64"
)]
fn token(numbers: &[u64]) -> String {
    let mut octets = Vec::new();
    for &number in numbers {
        let mut n = number;
        while n >= 0x80 {
            octets.push(u8::try_from(n & 0x7f).unwrap() | 0x80);
            n >>= 7;
        }
        octets.push(u8::try_from(n).unwrap());
    }
    let letter = |value: u64| {
        let at = usize::try_from(value).unwrap();
        LETTERS.get(at).map(|&letter| char::from(letter)).unwrap()
    };
    let mut text = String::new();
    let (mut acc, mut bits) = (0u64, 0u32);
    for octet in octets {
        acc = (acc << 8) | u64::from(octet);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            text.push(letter((acc >> bits) & 0x3f));
        }
    }
    if bits > 0 {
        text.push(letter((acc << (6 - bits)) & 0x3f));
    }
    text
}

/// `given` split into its version, target, drawn choices and world choices.
fn parts(given: &str) -> (u64, u64, Vec<u64>, Vec<u64>) {
    let numbers = numbers(given);
    let (&[version, target, count], rest) = numbers.split_first_chunk::<3>().unwrap();
    let (drawn, world) = rest
        .split_at_checked(usize::try_from(count).unwrap())
        .unwrap();
    let (&count, world) = world.split_first().unwrap();
    assert_eq!(usize::try_from(count).unwrap(), world.len(), "{given}");
    (version, target, drawn.to_vec(), world.to_vec())
}

/// The token of the given parts, the inverse of [`parts`].
fn joined(version: u64, target: u64, drawn: &[u64], world: &[u64]) -> String {
    let mut out = vec![version, target, u64::try_from(drawn.len()).unwrap()];
    out.extend_from_slice(drawn);
    out.push(u64::try_from(world.len()).unwrap());
    out.extend_from_slice(world);
    token(&out)
}

/// `given` with its world choices set to `world`.
fn with_world(given: &str, world: &[u64]) -> String {
    let (version, target, drawn, _) = parts(given);
    joined(version, target, &drawn, world)
}

/// `given` with its drawn choices changed by `change`.
fn with_choices(given: &str, change: impl FnOnce(&mut Vec<u64>)) -> String {
    let (version, target, mut drawn, world) = parts(given);
    change(&mut drawn);
    joined(version, target, &drawn, &world)
}

/// A first failing run writes the file in its one form: the comment line,
/// a blank line, the header, the `replay:` line with the report's token and a
/// `draw:` line for each drawn value, with LF line ends (D-1828, D-1975).
// @decisions: D-1828, D-1975
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_first_failing_run_writes_the_file() {
    let (package, token) = failed_once();
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{}", entry("[app \"fails\" 1]", &token, &["5"]))
    );
}

/// The next run replays the entry before any generated case and reports it
/// with its own first line, and the file stays as it was (D-1829).
// @decisions: D-1829
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_second_run_reports_the_entry() {
    let (package, token) = failed_once();
    let written = package.failures().unwrap();
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let (_, block) = out.stdout.split_once("---- app \"fails\" ----\n").unwrap();
    let first = block.lines().next().unwrap();
    assert!(
        first.starts_with("property failed on a case of cheby.failures, shrunk in "),
        "{}",
        out.stdout
    );
    assert!(first.ends_with(" runs"), "{first}");
    assert_eq!(token_of(&out.stdout), token);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), written);
}

/// An entry written by hand from a token, without `draw:` lines, passes and
/// gains its lines, with no note (D-1829, D-1974).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_hand_written_entry_gains_its_draw_lines() {
    let (package, token) = failed_once();
    let written = package.failures().unwrap();
    package.main(PASSES);
    package.set_failures(&format!("[app \"fails\" 1]\nreplay: {token}\n"));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), written);
}

/// `FAILS` with its test renamed and values ten times as large, so its
/// token draws other text.
const STALE: &str = "//! A test renamed, with another generator.

import std::gen
import std::property

test \"kept\" {
  let digits = gen::int_between(0, 9)
  let tens = gen::map(digits, fn(n) { n * 10 })
  use n <- property::for_all(tens)
  assert n <= 90
}
";

/// The stale entries of `STALE`, out of the sorted order: one whose replay
/// draws other text, one of the renamed test, and one whose token does not
/// decode.
fn stale_entries(token: &str) -> String {
    [
        entry("[app \"kept\" 1]", token, &["5"]),
        entry("[app \"fails\" 1]", token, &["5"]),
        entry("[app \"kept\" 1]", "zz", &[]),
    ]
    .concat()
}

/// The notes of [`stale_entries`], in their order.
fn stale_notes(token: &str) -> String {
    [
        stale("[app \"kept\" 1]", token),
        stale("[app \"fails\" 1]", token),
        stale("[app \"kept\" 1]", "zz"),
    ]
    .concat()
}

/// A renamed test, a changed generator whose replay passes with other text
/// and a token that does not decode each give a stale note after the
/// summary, in the file's order, and change neither the file, the output
/// before the notes nor the exit status (D-1829, D-1974, D-2004).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn stale_entries_give_notes_after_the_summary() {
    let (package, token) = failed_once();
    package.main(STALE);
    let listed = stale_entries(&token);
    package.set_failures(&listed);
    let (status, text) = package.merged(&[]);
    assert_eq!(status, Some(0), "{text}");
    let summary = "test result: ok. 1 passed; 0 failed; 0 filtered out\n";
    let notes = stale_notes(&token);
    assert!(text.ends_with(&format!("{summary}{notes}")), "{text}");
    assert_eq!(package.failures().unwrap(), listed);
    let without = package.test(&["--no-failure-file"]);
    let with = package.test(&[]);
    assert_eq!(with.stdout, without.stdout);
    assert_eq!(with.stderr, notes);
    assert_eq!(with.status, without.status);
}

/// A second property over the generator of [`STALE`], and a plain test that
/// fails.
const ALSO: &str = "
test \"also\" {
  let digits = gen::int_between(0, 9)
  let tens = gen::map(digits, fn(n) { n * 10 })
  use n <- property::for_all(tens)
  assert n <= 90
}

test \"plain\" {
  let sum = 1 + 1
  assert sum == 3
}
";

/// `--prune-failures` removes exactly the stale entries, keeps an entry that
/// passes, and leaves the exit status what it is without the flag, here 1
/// for a plain failing test; pruning the last entry leaves the comment
/// line, or the file's own leading comments in its place (D-1829, D-1975,
/// D-2021).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn pruning_removes_exactly_the_stale_entries() {
    let (package, token) = failed_once();
    package.main(&format!("{STALE}{ALSO}"));
    let kept = entry("[app \"also\" 1]", &token, &["50"]);
    package.set_failures(&format!("{}{kept}", stale_entries(&token)));
    let without = package.test(&["--no-failure-file"]);
    assert_eq!(without.status, Some(1), "{}", without.stderr);
    let pruned = package.test(&["--prune-failures"]);
    assert_eq!(pruned.status, Some(1), "{}", pruned.stderr);
    assert_eq!(pruned.stdout, without.stdout);
    assert_eq!(pruned.stderr, stale_notes(&token));
    assert_eq!(package.failures().unwrap(), format!("{COMMENT}{kept}"));

    package.main(PASSES);
    let gone = entry("[app \"gone\" 1]", &token, &[]);
    package.set_failures(&gone);
    let last = package.test(&["--prune-failures"]);
    assert_eq!(last.status, Some(0), "{}", last.stderr);
    assert_eq!(package.failures().unwrap(), COMMENT);
    package.set_failures(&format!("# Our own words.\n{gone}"));
    let last = package.test(&["--prune-failures"]);
    assert_eq!(last.status, Some(0), "{}", last.stderr);
    assert_eq!(package.failures().unwrap(), "# Our own words.\n");
}

/// A filter or `--module` leaves the entries outside it untouched, also
/// those that would be stale, and an orphan inside it is stale; the filter
/// matches the full name of an entry's header (D-1974).
// @decisions: D-1974
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_filter_and_a_module_judge_only_their_entries() {
    let (package, token) = failed_once();
    package.main(PASSES);
    package.write(
        "src/util.cheby",
        "//! Helpers.

import std::gen
import std::property

test \"util\" {
  use n <- property::for_all(gen::int_between(0, 9))
  assert n >= 0
}
",
    );
    let outside = [
        entry("[app \"fails\" 1]", "zz", &[]),
        entry("[app \"gone\" 1]", &token, &[]),
    ]
    .concat();
    package.set_failures(&format!(
        "{outside}{}",
        entry("[app::util \"gone\" 1]", &token, &[])
    ));
    let gone = stale("[app \"gone\" 1]", &token);
    let util_gone = stale("[app::util \"gone\" 1]", &token);
    for (args, notes) in [
        (["--module", "app::util"].as_slice(), util_gone.clone()),
        (&["util"], util_gone.clone()),
        (&["gone"], format!("{gone}{util_gone}")),
        (&["--module", "app::util", "--prune-failures"], util_gone),
    ] {
        let out = package.test(args);
        assert_eq!(out.status, Some(0), "{args:?}: {}", out.stderr);
        assert_eq!(out.stderr, notes, "{args:?}");
    }
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{outside}"),
        "only the stale entry inside the module is pruned"
    );
}

/// A `js` entry is left alone on native, also by `--prune-failures`. A
/// token whose target byte names no target but that holds a world choice
/// does not decode, so its entry is stale under the `native` word and under
/// no target word, and so is a `native` entry whose token does not decode
/// (D-1829, D-1963, D-2047, D-2062).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_js_entry_is_left_alone() {
    let (package, token) = failed_once();
    assert_eq!(with_world(&token, &[]), token, "the codec round-trips");
    let world = with_world(&token, &[1]);
    package.main(PASSES);
    let (bare, js, native) = (
        "[app \"fails\" 1]",
        "[app \"fails\" 1 js]",
        "[app \"fails\" 1 native]",
    );
    let kept = entry(js, &world, &[]);
    package.set_failures(
        &[
            entry(bare, &world, &[]),
            kept.clone(),
            entry(native, &world, &[]),
            entry(native, "zz", &[]),
        ]
        .concat(),
    );
    let out = package.test(&["--prune-failures"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stderr,
        [
            stale(bare, &world),
            stale(native, &world),
            stale(native, "zz")
        ]
        .concat()
    );
    assert_eq!(package.failures().unwrap(), format!("{COMMENT}{kept}"));
}

/// An entry whose token holds world choices of `native` is followed on
/// native, under the `native` word and under no target word: it passes and
/// gains its `draw:` lines, with no note. One whose token names `js` is
/// stale under either word (D-1835, D-2047, D-2062). The worlds are all
/// zeros, which a strict run follows also when no decision reads them.
/// That an entry without a word whose token names `js` is stale, judged
/// like a `native` one (D-1992), is not settled by a decision yet.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_native_entry_with_a_schedule_is_followed() {
    let (package, token) = failed_once();
    let (version, target, drawn, world) = parts(&token);
    assert_eq!((target, world), (0, Vec::new()), "no world choice yet");
    let native = joined(version, 1, &drawn, &[0, 0]);
    let js = joined(version, 2, &drawn, &[0, 0]);
    package.main(PASSES);
    let (bare, native_word) = ("[app \"fails\" 1]", "[app \"fails\" 1 native]");
    package.set_failures(
        &[
            entry(bare, &native, &[]),
            entry(native_word, &native, &[]),
            entry(bare, &js, &[]),
            entry(native_word, &js, &[]),
        ]
        .concat(),
    );
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let notes = [stale(bare, &js), stale(native_word, &js)];
    assert_eq!(out.stderr.lines().count(), 2, "{}", out.stderr);
    for note in notes {
        assert!(out.stderr.contains(&note), "{note} in {}", out.stderr);
    }
    let file = package.failures().unwrap();
    for kept in [
        entry(bare, &native, &["5"]),
        entry(native_word, &native, &["5"]),
        entry(bare, &js, &[]),
        entry(native_word, &js, &[]),
    ] {
        assert!(file.contains(&kept), "{kept} in {file}");
    }
}

/// An entry without a target word whose token holds world choices of
/// `native` and fails is shrunk, reported and replaced by an entry with the
/// `native` word, whose token keeps the target byte and drops the world's
/// trailing zeros (D-1973, D-2047, D-2062). The property spawns and joins
/// a fiber, so each case records a world choice at the join, which the
/// shrinker lowers to 0.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_failing_entry_with_a_world_gets_the_native_word() {
    let package = Package::new(FAILS_IN_A_FIBER);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let token = token_of(&out.stdout);
    assert_eq!(parts(&token).1, 1, "the first failure's token names native");
    let (version, _, drawn, _) = parts(&token);
    let mut larger = drawn.clone();
    *larger.last_mut().unwrap() = 8;
    let given = joined(version, 1, &larger, &[0, 0]);
    package.set_failures(&entry("[app \"fails\" 1]", &given, &[]));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let reported = token_of(&out.stdout);
    assert_eq!(reported, joined(version, 1, &drawn, &[]));
    assert_eq!(
        package.failures().unwrap(),
        format!(
            "{COMMENT}{}",
            entry("[app \"fails\" 1 native]", &reported, &["5"])
        )
    );
}

/// With `--no-failure-file` a file that does not parse is not read, and a
/// failing property writes nothing, neither into it nor into a new file
/// (D-1828).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn no_failure_file_neither_reads_nor_writes() {
    let package = Package::new(FAILS);
    let out = package.test(&["--no-failure-file"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(package.failures(), None);
    package.set_failures("junk\n");
    let out = package.test(&["--no-failure-file"]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), "junk\n");
}

/// A file that does not parse is the tool error `cheby.failures:<line>: …`
/// with status 1 before any compile, so the source's type error is not
/// shown (D-1828, D-2003).
#[test]
fn a_file_that_does_not_parse_stops_before_the_compile() {
    let package = Package::new(
        "//! A test that does not type-check.

test \"typed\" {
  let n: Int = \"one\"
  assert n == 1
}
",
    );
    package.set_failures("# A comment.\n\njunk\n");
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "error: cheby.failures:3: a line outside an entry\n"
    );
    assert_eq!(package.failures().unwrap(), "# A comment.\n\njunk\n");
}

/// A package directory that cannot be written gives
/// `note: cannot write cheby.failures: <error>` after the summary, writes
/// nothing and keeps the exit status; the system's text is not pinned
/// (D-1975, D-2004).
#[cfg(unix)]
#[test]
fn a_failed_write_is_a_note() {
    use std::os::unix::fs::PermissionsExt as _;
    /// Makes the directory writable again when dropped, so a failed
    /// assertion leaves no read-only directory behind.
    struct Writable<'a>(&'a Path);
    impl Drop for Writable<'_> {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
    let package = Package::new(FAILS);
    let without = package.test(&["--no-failure-file"]);
    std::fs::set_permissions(package.root(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable_again = Writable(package.root());
    // Root writes into a read-only directory anyway: then there is
    // nothing to check.
    let probe = package.root().join("probe");
    let writable = std::fs::write(&probe, "").is_ok();
    let _ = std::fs::remove_file(&probe);
    let ran = (!writable).then(|| (package.test(&[]), package.merged(&[])));
    drop(writable_again);
    if let Some((out, (status, merged))) = ran {
        assert_eq!(out.status, Some(1), "{}", out.stderr);
        assert_eq!(out.stdout, without.stdout);
        let error = out
            .stderr
            .strip_prefix("note: cannot write cheby.failures: ");
        assert!(
            error.is_some_and(|error| error.lines().count() == 1 && error.ends_with('\n')),
            "{}",
            out.stderr
        );
        assert_eq!(package.failures(), None);
        assert_eq!(status, Some(1), "{merged}");
        let (before, note) = merged
            .strip_suffix('\n')
            .and_then(|text| text.rsplit_once('\n'))
            .unwrap();
        assert!(
            before.ends_with("\ntest result: FAILED. 0 passed; 1 failed; 0 filtered out"),
            "the note comes after the summary: {merged}"
        );
        assert!(
            note.starts_with("note: cannot write cheby.failures: "),
            "{merged}"
        );
    }
}

/// A test that catches its property's failure and passes writes no entry,
/// yet its entries get verdicts: one without `draw:` lines gains them, and
/// a failing entry of a case that would shrink further is not replaced
/// (D-1973, D-1974).
// @decisions: D-1973
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_caught_failure_writes_no_entry() {
    let (package, token) = failed_once();
    package.remove_failures();
    package.main(
        "//! A property failure that its test catches.

import std::fiber
import std::gen
import std::property

test \"caught\" {
  let outcome = {
    use _ <- fiber::scope()
    use n <- property::for_all(gen::int_between(0, 9))
    assert n < 5
  }
  let assert Err(_) = outcome
}
",
    );
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stdout);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures(), None);

    // The files start with the comment line, so the rewrite keeps it
    // whatever it does with a file without one.
    let header = "[app \"caught\" 1]";
    package.set_failures(&format!("{COMMENT}{header}\nreplay: {token}\n"));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stdout);
    assert_eq!(out.stderr, "");
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{}", entry(header, &token, &["5"]))
    );

    let nine = with_choices(&token, |choices| *choices.last_mut().unwrap() = 9);
    let larger = format!("{COMMENT}{}", entry(header, &nine, &["9"]));
    package.set_failures(&larger);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stdout);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), larger, "not replaced");
}

/// A test whose property 1 fails never starts its property 2, so the entry
/// of property 2, which could not be followed, is kept with no note, beside
/// the new entry of property 1 (D-1973, D-1974, D-1989).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_failing_first_property_keeps_the_entry_of_the_second() {
    let package = Package::new(
        "//! Two properties in one test.

import std::gen
import std::property

test \"two\" {
  let digits = gen::int_between(0, 9)
  let first = fn() {
    let n = property::draw(digits)
    assert n < 5
  }
  property::check(first)
  use m <- property::for_all(digits)
  assert m <= 9
}
",
    );
    let second = entry("[app \"two\" 2]", "zz", &[]);
    package.set_failures(&second);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    let first = entry("[app \"two\" 1]", &token_of(&out.stdout), &["5"]);
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{first}{second}")
    );
}

/// A rewrite keeps the comment paragraphs before the first header and the
/// comments directly above each header, which move with their entries, and
/// drops the others: one inside an entry and a paragraph between entries.
/// A comment run that starts the file stays at the start when the entry
/// below it moves or is pruned (D-1975, D-2003).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_rewrite_keeps_the_leading_comments_and_those_above_an_entry() {
    let (package, token) = failed_once();
    package.main(PASSES);
    let leading = "# Ours.\n# Two lines.\n\n# A second paragraph.\n";
    let other = "\n# Above the other.\n[app \"kept\" 1]\nreplay: zz\n";
    let above = "\n# Above the entry.\n";
    package.set_failures(&format!(
        "{leading}{other}\n# Between the entries.\n{above}[app \"fails\" 1]\nreplay: {token}\n\
         # Inside the entry.\n"
    ));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, stale("[app \"kept\" 1]", "zz"));
    assert_eq!(
        package.failures().unwrap(),
        format!("{leading}{above}[app \"fails\" 1]\nreplay: {token}\ndraw: 5\n{other}"),
        "the entry gained its line, moved with its comment and lost the one inside it"
    );

    let start = "# Starts the file.\n";
    let fails = entry("[app \"fails\" 1]", &token, &["5"]);
    let later = "[app \"later\" 1]\nreplay: zz\n";
    package.set_failures(&format!(
        "{start}{later}\n[app \"fails\" 1]\nreplay: {token}\n"
    ));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        package.failures().unwrap(),
        format!("{start}{fails}\n{later}"),
        "the first entry moved and the comment stayed at the start"
    );

    package.set_failures(&format!(
        "{start}[app \"gone\" 1]\nreplay: {token}\n{fails}"
    ));
    let out = package.test(&["--prune-failures"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        package.failures().unwrap(),
        format!("{start}{fails}"),
        "the first entry was pruned and the comment stayed"
    );
}

/// A property whose verdict depends on the order of a map's keys, which
/// follows the hash seed of the case (D-1815, D-1961).
const KEYS: &str = "//! A property that depends on the order of a map's keys.

import std::gen
import std::list
import std::map
import std::property

test \"keys\" {
  use a <- property::for_all(gen::int_between(0, 1000))
  let m = map::from_list([(a, 1), (a + 1, 2)])
  let keys = map::keys(m)
  assert list::first(keys) == Some(a)
}
";

/// The hash seed of a case is one of its choices, so a property that
/// depends on the order of a map's keys gives the same output in six fresh
/// processes, and its entry fails again in the next one (D-1807, D-1815,
/// D-1961).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_case_s_hash_seed_follows_it_into_other_processes() {
    let package = Package::new(KEYS);
    let first = package.test(&["--no-failure-file"]);
    assert_eq!(first.status, Some(1), "{}", first.stderr);
    for run in 0..5 {
        assert_eq!(package.test(&["--no-failure-file"]), first, "run {run}");
    }
    assert_eq!(package.test(&[]), first);
    let token = token_of(&first.stdout);
    let draws = draws_of(&first.stdout);
    let draws: Vec<&str> = draws.iter().map(String::as_str).collect();
    assert_eq!(draws.len(), 1, "{}", first.stdout);
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{}", entry("[app \"keys\" 1]", &token, &draws))
    );
    let again = package.test(&[]);
    assert_eq!(again.status, Some(1), "{}", again.stderr);
    assert!(
        again
            .stdout
            .contains("\nproperty failed on a case of cheby.failures, shrunk in "),
        "{}",
        again.stdout
    );
    assert_eq!(token_of(&again.stdout), token);
}

/// `--seed random` prints `note: seed N`, the report shows that seed, and
/// `--seed N` repeats the run (D-1807, D-1980).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_random_seed_is_printed_and_repeats() {
    let package = Package::new(FAILS);
    let random = package.test(&["--no-failure-file", "--seed", "random"]);
    assert_eq!(random.status, Some(1), "{}", random.stderr);
    let seed = random
        .stderr
        .strip_prefix("note: seed ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .unwrap();
    assert!(seed.parse::<u64>().is_ok(), "{seed}");
    assert!(
        random.stdout.contains(&format!("\nseed: {seed}  replay: ")),
        "{}",
        random.stdout
    );
    let fixed = package.test(&["--no-failure-file", "--seed", seed]);
    assert_eq!(fixed.status, Some(1), "{}", fixed.stderr);
    assert_eq!(fixed.stderr, "");
    assert_eq!(fixed.stdout, random.stdout);
}

/// Entries cut short by one choice, with one choice more, or with a choice
/// above its bound cannot be followed: when the property passes each is
/// stale; when it fails, the one with a choice more fails, and is shrunk,
/// reported and replaced, never stale, while the others are stale and the
/// generated cases add the shrunk entry beside them (D-1963, D-1974,
/// D-1989).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn entries_that_cannot_be_followed() {
    let (package, token) = failed_once();
    assert_eq!(with_choices(&token, |_| {}), token, "the codec round-trips");
    let short = with_choices(&token, |choices| {
        choices.pop();
    });
    let long = with_choices(&token, |choices| choices.push(0));
    let above = with_choices(&token, |choices| *choices.last_mut().unwrap() = 10);
    let header = "[app \"fails\" 1]";
    package.main(PASSES);
    let listed = [
        entry(header, &short, &[]),
        entry(header, &long, &["5"]),
        entry(header, &above, &[]),
    ]
    .concat();
    package.set_failures(&listed);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stderr,
        [
            stale(header, &short),
            stale(header, &long),
            stale(header, &above)
        ]
        .concat()
    );
    assert_eq!(package.failures().unwrap(), listed);

    package.main(FAILS);
    package.set_failures(&entry(header, &long, &["5"]));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert!(
        out.stdout
            .contains("\nproperty failed on a case of cheby.failures, shrunk in "),
        "{}",
        out.stdout
    );
    assert_eq!(token_of(&out.stdout), token);
    assert_eq!(
        package.failures().unwrap(),
        format!("{COMMENT}{}", entry(header, &token, &["5"])),
        "the entry is replaced by its shrunk case"
    );

    // The file starts with the comment line, so the rewrite keeps it
    // whatever it does with a file without one.
    package.set_failures(&format!(
        "{COMMENT}{}{}",
        entry(header, &short, &[]),
        entry(header, &above, &[])
    ));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert!(
        out.stdout.contains("\nproperty failed after "),
        "the generated cases fail: {}",
        out.stdout
    );
    assert_eq!(
        out.stderr,
        [stale(header, &short), stale(header, &above)].concat()
    );
    assert_eq!(token_of(&out.stdout), token);
    let mut entries = [(&short, &[][..]), (&above, &[][..]), (&token, &["5"][..])];
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let written: String = entries
        .iter()
        .map(|(given, draws)| entry(header, given, draws))
        .collect();
    assert_eq!(package.failures().unwrap(), format!("{COMMENT}{written}"));
}

/// A strict replay whose case is skipped is stale (D-1994), and an entry
/// whose replay is not deterministic stays as it was, with no entry added
/// (D-1995).
// @decisions: D-1995
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_skipped_entry_is_stale_and_a_flaky_one_stays() {
    let (package, token) = failed_once();
    let header = "[app \"fails\" 1]";
    package.main(
        "//! A property that skips 5.

import std::gen
import std::property

test \"fails\" {
  use n <- property::for_all(gen::int_between(0, 9))
  property::assume(n != 5)
  assert n <= 9
}
",
    );
    let listed = entry(header, &token, &["5"]);
    package.set_failures(&listed);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, stale(header, &token));
    assert_eq!(package.failures().unwrap(), listed);

    let marker = package.root().join("marker");
    package.main(&format!(
        "//! A property that fails only the first time.

import std::file
import std::gen
import std::property
import std::result

test \"fails\" {{
  use n <- property::for_all(gen::int_between(0, 9))
  let created = file::create_new({:?})
  assert result::is_error(created) || n > 100
}}
",
        marker.to_str().unwrap()
    ));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert!(
        out.stdout.contains("\nproperty is not deterministic\n"),
        "{}",
        out.stdout
    );
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), listed);

    // A generated case that fails as not deterministic adds no entry, so
    // no file is created.
    package.remove_failures();
    std::fs::remove_file(&marker).unwrap();
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert!(
        out.stdout.contains("\nproperty is not deterministic\n"),
        "{}",
        out.stdout
    );
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures(), None);
}

/// The entries of a property that runs under `property::with_replay`, and
/// an entry after the first failing entry of a property, get no verdict:
/// no note and no change, though each would be stale (D-1989).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn entries_without_a_verdict_are_left_alone() {
    let (package, token) = failed_once();
    let written = package.failures().unwrap();
    let header = "[app \"fails\" 1]";
    package.main(&format!(
        "//! A property under a replay token.

import std::gen
import std::property

test \"fails\" {{
  use <- property::with_replay(\"{token}\")
  use n <- property::for_all(gen::int_between(0, 9))
  assert n <= 9
}}
"
    ));
    let listed = [entry(header, &token, &["4"]), entry(header, "zz", &[])].concat();
    package.set_failures(&listed);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), listed);

    package.main(FAILS);
    let listed = format!("{written}{}", entry(header, "zz", &[]));
    package.set_failures(&listed);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert!(
        out.stdout
            .contains("\nproperty failed on a case of cheby.failures, shrunk in "),
        "{}",
        out.stdout
    );
    assert_eq!(out.stderr, "");
    assert_eq!(package.failures().unwrap(), listed);
}

/// A machine whose commands `commands` draws and whose system is right, in a
/// property that fails when its largest command is not below `bound`. The
/// system keeps the largest command in a channel of the case, which the body
/// reads after `run_sequential` returns, so the record of a failing case holds
/// the step that ends the commands too.
fn machine(commands: &str, bound: u32) -> String {
    format!(
        "//! A machine whose largest command fails the property.

import std::channel
import std::gen
import std::int
import std::property

test \"machine\" {{
  use <- property::check()
  let (tx, rx) = channel::new::<Int>(1)
  let assert Ok(_) = channel::send_now(tx, 0)
  let machine = property::Machine {{
    start: Nil,
    command: fn(_) {{ {commands} }},
    expect: fn(state, command) {{ (state, command) }},
  }}
  property::run_sequential(machine, fn(command) {{
    let assert Some(Ok(most)) = channel::receive_now(rx)
    let assert Ok(_) = channel::send_now(tx, int::max(most, command))
    command
  }})
  let assert Some(Ok(most)) = channel::receive_now(rx)
  assert most < {bound}
}}
"
    )
}

/// The commands of [`machine`]: a number from 0 to 9.
const DIGITS: &str = "gen::int_between(0, 9)";

/// The commands of [`machine`] ten times as large.
const TENS: &str = "gen::map(gen::int_between(0, 9), fn(n) { n * 10 })";

/// A failing machine writes each of its commands as a `draw:` line with the
/// command's debug text, and the step that ends the commands writes none.
/// The property fails after `run_sequential` returns, so the record holds
/// every step and a strict replay of a passing property follows it to its end.
/// A property fixed with the same commands passes its replay and keeps the
/// entry, with no note. One whose commands are ten times as large passes its
/// replay with other text, so the entry is stale by text, with a note after
/// the summary (D-1963, D-1974, D-2196).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_machine_writes_its_commands_and_a_changed_model_is_stale() {
    let package = Package::new(&machine(DIGITS, 5));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    assert!(
        out.stdout.contains("\n  command 1 at src/main.cheby:"),
        "{}",
        out.stdout
    );
    let token = token_of(&out.stdout);
    // The two seeds, then a step with the command 5, then the step that ends
    // the commands.
    let (_, _, drawn, _) = parts(&token);
    assert_eq!(drawn.len(), 5, "{token}: {drawn:?}");
    let header = "[app \"machine\" 1]";
    let written = format!("{COMMENT}{}", entry(header, &token, &["5"]));
    assert_eq!(package.failures().unwrap(), written);

    package.main(&machine(DIGITS, 10));
    let (status, text) = package.merged(&[]);
    assert_eq!(status, Some(0), "{text}");
    let summary = "test result: ok. 1 passed; 0 failed; 0 filtered out\n";
    assert!(text.ends_with(summary), "{text}");
    assert_eq!(package.failures().unwrap(), written);

    package.main(&machine(TENS, 100));
    let (status, text) = package.merged(&[]);
    assert_eq!(status, Some(0), "{text}");
    let note = stale(header, &token);
    assert!(text.ends_with(&format!("{summary}{note}")), "{text}");
    assert_eq!(package.failures().unwrap(), written);
}

/// A machine of digits whose model expects -1 for 9 and every other digit
/// back, with `perform` as the system. Its failure is the comparison of a
/// command inside `run_sequential`, so the record of a failing case ends at
/// the failing command.
fn nines(perform: &str) -> String {
    format!(
        "//! A machine whose system may give 9 back where the model expects -1.

import std::gen
import std::property

test \"machine\" {{
  use <- property::check()
  let machine = property::Machine {{
    start: Nil,
    command: fn(_) {{ gen::int_between(0, 9) }},
    expect: fn(state, command) {{
      case command {{
        9 => (state, -1)
        _ => (state, command)
      }}
    }},
  }}
  property::run_sequential(machine, fn(command) {{ {perform} }})
}}
"
    )
}

/// The system of [`nines`] that gives every command back.
const NINES_BROKEN: &str = "command";

/// The system of [`nines`] fixed: -1 for 9, every other digit back.
const NINES_FIXED: &str = "command - command / 9 * 10";

/// D-2206, D-1829, D-1963: a machine that fails at a command writes an entry
/// whose record ends at that command. Once the system is fixed, the entry's
/// strict replay draws the next step past the end of its record, which reads
/// a stop: the property passes and keeps the entry as a passing one, with no
/// stale note, where before D-2206 such an entry was stale.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_machines_entry_passes_its_replay_once_the_system_is_fixed() {
    let package = Package::new(&nines(NINES_BROKEN));
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let token = token_of(&out.stdout);
    // The two seeds, then the step that drew 9; no step after it.
    let (_, _, drawn, _) = parts(&token);
    assert_eq!(drawn.len(), 4, "{token}: {drawn:?}");
    let header = "[app \"machine\" 1]";
    let written = format!("{COMMENT}{}", entry(header, &token, &["9"]));
    assert_eq!(package.failures().unwrap(), written);

    package.main(&nines(NINES_FIXED));
    let (status, text) = package.merged(&[]);
    assert_eq!(status, Some(0), "{text}");
    let summary = "test result: ok. 1 passed; 0 failed; 0 filtered out\n";
    assert!(text.ends_with(summary), "{text}");
    assert_eq!(package.failures().unwrap(), written);
}

/// A count of additions in a channel, done on two fibers of `run_parallel`.
/// The first seven additions are one step, and the later ones two, so two
/// additions at once can lose one only after seven: the shrunk case keeps a
/// prefix of commands, then commands of both lists. Each command is the count
/// the model expects after it, so the commands of a list differ, and each
/// list starts from the count after the prefix (D-2202).
const PARALLEL: &str = "//! A count that can lose an addition once seven are done.

import std::channel
import std::gen
import std::property

/// Adds one to the count in the channel's one slot: in one step for the first
/// seven, and in two steps after that, so two additions at once can lose one.
fn added(tx: channel::Sender<Int>, rx: channel::Receiver<Int>) -> Int {
  let assert Ok(done) = channel::receive(rx)
  case done < 7 {
    True => {
      let assert Ok(_) = channel::send(tx, done + 1)
      done + 1
    }
    False => {
      let assert Ok(_) = channel::send(tx, done)
      let assert Ok(_) = channel::receive(rx)
      let assert Ok(_) = channel::send(tx, done + 1)
      done + 1
    }
  }
}

test \"parallel\" {
  use <- property::check()
  let (tx, rx) = channel::new::<Int>(1)
  let assert Ok(_) = channel::send(tx, 0)
  let machine = property::Machine {
    start: 0,
    command: fn(count) { gen::constant(count + 1) },
    expect: fn(count, _) { (count + 1, count + 1) },
  }
  property::run_parallel(machine, 2, fn(_) { added(tx, rx) })
  Nil
}
";

/// A line `command <k> at <place>[, list <i>]: <value>` of a report.
#[derive(Debug, PartialEq)]
struct CommandLine {
    number: u32,
    list: Option<u32>,
    value: String,
}

/// The `command` lines of a report, in order.
fn commands_of(report: &str) -> Vec<CommandLine> {
    report
        .lines()
        .filter_map(|line| line.strip_prefix("  command "))
        .filter_map(|rest| {
            let (head, value) = rest.rsplit_once(": ")?;
            let (number, place) = head.split_once(" at ")?;
            let list = place
                .rsplit_once(", list ")
                .map(|(_, list)| list.parse().unwrap());
            Some(CommandLine {
                number: number.parse().unwrap(),
                list,
                value: value.to_owned(),
            })
        })
        .collect()
}

/// A failure of `run_parallel` writes the commands of its prefix and of its
/// lists as `draw:` lines, in the order drawn, as its report shows them: the
/// prefix, then list 1, then list 2, numbered from 1 upward. Each list starts
/// from the model's state after the prefix. The next run replays the entry,
/// fails the same way, with the same commands and token, and leaves the file
/// as it was. Its spawns and joins are world choices, so the entry has the
/// `native` word (D-1829, D-1973, D-1974, D-2196, D-2202).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn a_parallel_failure_writes_its_prefix_and_lists_and_replays() {
    let package = Package::new(PARALLEL);
    let out = package.test(&[]);
    assert_eq!(out.status, Some(1), "{}", out.stderr);
    let token = token_of(&out.stdout);
    let commands = commands_of(&out.stdout);
    // Numbered from 1 upward, in the order prefix, list 1, list 2, each part
    // not empty.
    let numbers: Vec<u32> = commands.iter().map(|line| line.number).collect();
    let upward: Vec<u32> = (1..=u32::try_from(commands.len()).unwrap()).collect();
    assert_eq!(numbers, upward, "{}", out.stdout);
    let lists: Vec<Option<u32>> = commands.iter().map(|line| line.list).collect();
    let prefix = lists.iter().take_while(|list| list.is_none()).count();
    let first = lists[prefix..]
        .iter()
        .take_while(|list| **list == Some(1))
        .count();
    let second = &lists[prefix + first..];
    assert!(
        prefix > 0 && first > 0 && !second.is_empty(),
        "{}",
        out.stdout
    );
    assert!(second.iter().all(|list| *list == Some(2)), "{}", out.stdout);
    // The prefix counts from 1; each list counts on from the prefix's end.
    let values: Vec<String> = commands.iter().map(|line| line.value.clone()).collect();
    let counting = |from: usize, len: usize| -> Vec<String> {
        (from + 1..=from + len).map(|n| n.to_string()).collect()
    };
    let mut expected = counting(0, prefix);
    expected.extend(counting(prefix, first));
    expected.extend(counting(prefix, second.len()));
    assert_eq!(values, expected, "{}", out.stdout);
    let draws: Vec<&str> = values.iter().map(String::as_str).collect();
    // The case holds world choices of `native`, so its entry has the word
    // (D-1973, D-2047).
    let header = "[app \"parallel\" 1 native]";
    let written = format!("{COMMENT}{}", entry(header, &token, &draws));
    assert_eq!(package.failures().unwrap(), written);

    let again = package.test(&[]);
    assert_eq!(again.status, Some(1), "{}", again.stderr);
    let (_, block) = again
        .stdout
        .split_once("---- app \"parallel\" ----\n")
        .unwrap();
    assert!(
        block.starts_with("property failed on a case of cheby.failures, shrunk in "),
        "{}",
        again.stdout
    );
    assert!(
        block.contains("no order of the commands gives their results from the model\n"),
        "{}",
        again.stdout
    );
    assert_eq!(commands_of(&again.stdout), commands);
    assert_eq!(token_of(&again.stdout), token);
    assert_eq!(again.stderr, "");
    assert_eq!(package.failures().unwrap(), written);
}
