//! The guide for coding agents, end to end (D-1952): `cheby guide` prints
//! `docs/guide/agents.md`, `cheby new` writes it as `AGENTS.md`, and every
//! `cheby` code block of the guide is a module that checks without a
//! diagnostic, is in `cheby fmt`'s form and passes its own tests, as a
//! single file (D-1949). `cheby verify --mutate` proves each block that has a
//! contract and finds no change that it allows (D-3081), which needs Z3. So a renamed std function or a changed rule fails
//! here before the guide teaches it.
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::repo_root;
use cheby_test_support::z3::real_z3;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(300);

fn guide() -> String {
    std::fs::read_to_string(repo_root().join("docs/guide/agents.md"))
        .unwrap()
        .replace("\r\n", "\n")
}

fn cheby(dir: &Path, cache: &Path, args: &[&str]) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    cmd.arg("--color=never")
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env(CACHE_ENV, cache);
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// The `cheby` code blocks of the guide, in order.
fn blocks(guide: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in guide.lines() {
        match &mut current {
            Some(block) if line == "```" => {
                out.push(std::mem::take(block));
                current = None;
            }
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
            None if line == "```cheby" => current = Some(String::new()),
            None => {}
        }
    }
    out
}

#[test]
fn the_command_prints_the_guide() {
    let dir = FreshDir::create("cli-guide").unwrap();
    let cache = FreshDir::create("cli-guide-cache").unwrap();
    let out = cheby(dir.path(), cache.path(), &["guide"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stderr, "");
    assert_eq!(out.stdout, guide());
}

/// `cheby new` writes the guide as `AGENTS.md`, and `--no-guide` leaves it
/// out.
#[test]
fn a_new_package_has_the_guide() {
    let dir = FreshDir::create("cli-guide-new").unwrap();
    let cache = FreshDir::create("cli-guide-cache").unwrap();
    let with = cheby(dir.path(), cache.path(), &["new", "my_app"]);
    assert_eq!(
        (with.status, with.stdout.as_str(), with.stderr.as_str()),
        (Some(0), "", "")
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("my_app/AGENTS.md")).unwrap(),
        guide()
    );
    let without = cheby(dir.path(), cache.path(), &["new", "bare", "--no-guide"]);
    assert_eq!(without.status, Some(0), "{}", without.stderr);
    assert!(!dir.path().join("bare/AGENTS.md").exists());
    assert!(dir.path().join("bare/src/main.cheby").is_file());
}

/// Every code block is a whole module: no diagnostic, no formatting left
/// to do, and tests that pass.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs JIT code, which Windows cannot until M6 (D-545)"
)]
fn every_code_block_checks_formats_and_passes() {
    let blocks = blocks(&guide());
    assert!(blocks.len() >= 2, "{}", blocks.len());
    let dir = FreshDir::create("cli-guide-blocks").unwrap();
    let cache = FreshDir::create("cli-guide-cache").unwrap();
    let mut tests = 0;
    for (index, block) in blocks.iter().enumerate() {
        let file = format!("block{index}.cheby");
        std::fs::write(dir.path().join(&file), block).unwrap();
        let check = cheby(dir.path(), cache.path(), &["check", &file]);
        assert_eq!(
            (check.status, check.stderr.as_str()),
            (Some(0), ""),
            "block {index}:\n{block}"
        );
        let fmt = cheby(dir.path(), cache.path(), &["fmt", "--check", &file]);
        assert_eq!(
            fmt.status,
            Some(0),
            "block {index} is not formatted:\n{block}"
        );
        if block.contains("\ntest \"") {
            let test = cheby(dir.path(), cache.path(), &["test", &file]);
            assert_eq!(test.status, Some(0), "block {index}:\n{}", test.stdout);
            tests += 1;
        }
    }
    assert!(tests >= 2, "{tests} blocks have tests");
}

/// D-1982: the guide has a section on property tests, whose code is one of
/// the blocks that [`every_code_block_checks_formats_and_passes`] runs.
// @decisions: D-1982
#[test]
fn a_section_teaches_property_tests() {
    let guide = guide();
    let (_, section) = guide.split_once("\n## Property tests\n").unwrap();
    let section = section.split("\n## ").next().unwrap();
    assert!(
        blocks(section).iter().any(|block| {
            block.contains("\nimport std::gen\n")
                && block.contains("\ntest \"")
                && block.contains("property::for_all(")
        }),
        "{section}"
    );
}

/// D-2673: the guide has a section on contracts, with the ways never to get a
/// pass.
// @decisions: D-2673, D-3080
#[test]
fn a_section_teaches_contracts() {
    let guide = guide();
    let (_, section) = guide
        .split_once("\n## Contracts and `cheby verify`\n")
        .unwrap();
    let section = section.split("\n## ").next().unwrap();
    assert!(
        blocks(section).iter().any(|block| has_contract(block)),
        "{section}"
    );
    let (_, never) = section.split_once("\nNever get a pass").unwrap();
    for way in [
        "Weakening an `ensures` clause",
        "Strengthening a `requires` clause",
        "Dropping a module from `modules`",
    ] {
        assert!(never.contains(way), "{way}:\n{never}");
    }
}

/// Whether a block of the guide states a contract, which `cheby verify` can
/// prove.
fn has_contract(block: &str) -> bool {
    ["  requires ", "  ensures ", "  invariant "]
        .iter()
        .any(|clause| block.lines().any(|line| line.starts_with(clause)))
}

/// Every block with a contract verifies as the only module of a package, and
/// its contracts allow no change of its bodies, so the guide shows no weak
/// one. [`a_section_teaches_contracts`] holds that there is such a block.
// @decisions: D-3081
#[test]
fn every_block_with_a_contract_verifies() {
    let guide = guide();
    let blocks = blocks(&guide);
    let verified: Vec<_> = blocks.iter().filter(|block| has_contract(block)).collect();
    let Some(z3) = real_z3(CHEBY, env!("CARGO_TARGET_TMPDIR")) else {
        return;
    };
    let cache = FreshDir::create("cli-guide-cache").unwrap();
    for block in verified {
        let dir = FreshDir::create("cli-guide-verify").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [\"app\"]\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("src/main.cheby"), block).unwrap();
        let mut cmd = Command::new(CHEBY);
        process::clear_inherited(&mut cmd);
        cmd.args(["--color=never", "verify", "--mutate"])
            .current_dir(dir.path())
            .env(CACHE_ENV, cache.path())
            .env("CHEBY_Z3", &z3);
        let out = process::run(cmd, None, TIMEOUT).unwrap();
        assert_eq!(
            (out.status, out.stderr.as_str()),
            (Some(0), ""),
            "{block}\n{}",
            out.stdout
        );
        assert!(
            out.stdout.contains(" 0 disproved, 0 not proved")
                && !out.stdout.contains("mutate `app`: 0 changes"),
            "{}",
            out.stdout
        );
    }
}
