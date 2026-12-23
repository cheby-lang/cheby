//! The proofs that std ships (D-2579, D-3042, D-3043): `std/cheby.proofs` is
//! what the prover proves of the std that this `cheby` holds, and each pair of
//! a type of std and an interface with a contract is in `std_proofs/pairs.txt`,
//! as proved or with the reason why not. So a pair that comes, goes or stops
//! proving fails a test until someone has looked at it.
//!
//! `CHEBY_BLESS=1` rewrites the list. Without Z3 the tests that prove pass with
//! a message; `CI` has it.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std/cheby.proofs")
}

/// Runs `cheby verify --std` on the proof file in `dir`.
fn verify(dir: &Path, more: &[&str], z3: &str) -> RunOutput {
    let cache = FreshDir::create("std-proofs-cache").unwrap();
    let mut cmd = Command::new(CHEBY);
    process::clear_inherited(&mut cmd);
    cmd.args(["--color=never", "verify", "--std"])
        .arg(dir)
        .args(more)
        .env(CACHE_ENV, cache.path())
        .env("CHEBY_Z3", z3);
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// The pairs of the proof file `text`, without their hashes.
fn pairs(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| line.rsplit_once(' ').map(|(pair, _)| pair))
}

// @decisions: D-2579, D-3042, D-3043
#[test]
fn std_file_is_what_the_prover_proves() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let dir = FreshDir::create("std-proofs").unwrap();
    let file = dir.path().join("cheby.proofs");
    let text = std::fs::read_to_string(shipped()).unwrap();
    std::fs::write(&file, &text).unwrap();
    let out = verify(dir.path(), &["--check"], &z3);
    let report = format!("{}\n{}", out.stderr, out.stdout);
    assert_eq!(out.status, Some(0), "{report}");

    let mut list = String::new();
    for pair in pairs(&text) {
        writeln!(list, "proved: {pair}").unwrap();
    }
    for line in out.stdout.lines() {
        if let Some(kept) = line.strip_prefix("left in the builds the checks of ") {
            writeln!(list, "unproved: {kept}").unwrap();
        }
    }
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/std_proofs/pairs.txt");
    if std::env::var_os("CHEBY_BLESS").is_some_and(|v| v == "1") {
        std::fs::write(&golden, &list).unwrap();
    }
    let known = std::fs::read_to_string(&golden).unwrap_or_default();
    assert_eq!(
        known, list,
        "the pairs of std that are proved, or that keep their checks, have changed. Look at each \
         one, then write the list again with `CHEBY_BLESS=1 cargo xtask test -E \
         'binary_id(cheby_cli::std_proofs)'`"
    );
}

/// `--check` fails on a file with a line too few, a line too many and a line of
/// other code, and says how to renew it.
#[test]
fn std_check_fails_on_another_file() {
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let dir = FreshDir::create("std-proofs-stale").unwrap();
    let file = dir.path().join("cheby.proofs");
    let text = std::fs::read_to_string(shipped()).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    let (pair, hash) = first.rsplit_once(' ').unwrap();
    let zeros = "0".repeat(hash.len());
    for wrong in [
        rest.to_owned(),
        format!("{pair} {zeros}\n{rest}"),
        format!("{text}std::uuid::Uuid meets std::io::Source {hash}\n"),
    ] {
        std::fs::write(&file, &wrong).unwrap();
        let out = verify(dir.path(), &["--check"], &z3);
        assert_eq!(out.status, Some(1), "{}\n{}", out.stderr, out.stdout);
        assert!(
            out.stderr.contains("cargo xtask verify-std"),
            "{}",
            out.stderr
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), wrong);
    }
    let out = verify(dir.path(), &[], &z3);
    assert_eq!(out.status, Some(0), "{}\n{}", out.stderr, out.stdout);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}
