//! `cheby verify` end to end before the prover (D-2571, D-2708, D-2709):
//! the tool errors of `[verify]` and of the command line, a compile error,
//! a run with nothing to prove, and, with a script in place of Z3 through
//! `CHEBY_Z3`, the solver's check and the tool error that the prover is
//! not built yet. The fetch itself is `src/verify/solver.rs`'s tests.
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
        let mut cmd = Command::new(CHEBY);
        cmd.args(["--color=never", "verify"])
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
        process::run(cmd, None, TIMEOUT).unwrap()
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

#[cfg(unix)]
#[test]
fn a_named_solver_is_checked_and_the_prover_is_not_built_yet() {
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
    for (args, doing, modules) in [
        (&[][..], "prove", "`app::billing` and `app`"),
        (
            &["--check"][..],
            "check the proofs of",
            "`app::billing` and `app`",
        ),
        (&["--mutate", "app"][..], "plant faults in", "`app`"),
    ] {
        let out = package.verify(args, &env);
        assert_eq!(
            failed(&out),
            format!(
                "error: cannot {doing} {modules}: the solver, Z3 {version} at `{z3_text}`, is \
                 ready, but the prover that states the obligations comes later in M6\n"
            ),
            "{args:?}"
        );
    }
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
