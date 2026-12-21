//! Developer commands (docs/plan/m0-foundation.md, task 0.10):
//!
//! - `test`: builds the runtime archive, then runs every Rust test under
//!   cargo-nextest with one shared build cache and prints the harnesses'
//!   pending summary (D-1553, D-1554, D-1556, D-1950; [`mod@test`]).
//! - `doctor`: reports what is stale or missing in the checkout and on the
//!   machine, and changes nothing (D-1950; [`doctor`]).
//! - `dist`: builds the release archive of the host's target into
//!   `target/dist/` (D-2118; [`dist`]).
//! - `lld`: builds the pinned `lld` that `dist` embeds in `cheby` with
//!   the feature `bundled-linker` (D-2598, D-2603; [`lld`]).
//! - `z3`: builds the pinned Z3 and packs it as the asset of its mirror,
//!   which `cheby verify` fetches (D-2704, D-2705; [`z3`]).
//! - `affected`: prints the checks of CI that the changed files can fail,
//!   as commands, and runs them with `--run` (D-1948; [`affected`]).
//! - `bless`: rewrites the goldens of examples, UI tests and the language
//!   server's golden tests under `tests/lsp/` from the current `cheby`
//!   binary, including the goldens beside package UI tests (directories
//!   with their own `cheby.toml`). An example's `cheby test` trial has no
//!   goldens, so blessing only runs it, and the LSP harness ignores its
//!   trials that have none (D-1352). REPL transcripts are blessed by hand
//!   (`tests/repl/README.md`).
//! - `gen-bench`: generates a synthetic benchmark project.
//! - `check-determinism`: checks that outputs are the same byte for byte
//!   from different paths (D-264), executables of `cheby build` included
//!   (D-934).
//! - `check-native-libs`: checks the runtime archive's system-library list
//!   in `cheby_link` against `rustc --print native-static-libs` and opens
//!   each recorded file (D-933, D-943), and on Linux the stubs' table
//!   against the archive's imports and the host's glibc (D-2758).
//!
//! The commands that build `cheby` ([`build_cheby`]) build the runtime
//! archive `libcheby_rt_exe.a` in the same cargo invocation, since
//! `cheby build` links it (D-929).
//! - `coverage`: lists decisions cited in the spec that no UI test, REPL
//!   transcript or LSP golden test names, reading `@decisions` from each
//!   test's header (`src/main.cheby` of a package test), from each
//!   transcript's header (D-638) and from each test under `tests/lsp/`
//!   (D-1352).
//! - `decisions`: `show`, `search`, `next-id` and `lint` for the decision
//!   log, and `next-adr` for the ADRs; CI runs `lint` (D-1940, D-1941,
//!   D-1942, D-1943; [`decisions`]).
//! - `cross-check`: parses examples and UI tests with `tree-sitter-cheby`
//!   at the pinned commit and with the compiler parser, and fails if they
//!   disagree (D-272).
//! - `test-std`: checks every shipped std module with its `test` blocks
//!   and runs them, one batch per module (D-479, D-542), and fails on a
//!   warning in any std module (D-1955); `--release` builds them in the
//!   release profile, and `--seed N`, a whole number from 0 to 2^53 - 1,
//!   sets the seed of every std test's session, 0 by default (D-1983).
//! - `test-browsers`: runs some examples, built for `js`, in headless
//!   Chromium, Firefox and `WebKit` (D-2286; [`browsers`]).
//! - `bench-compile`: compile-speed numbers on generated projects (I1,
//!   D-247, plan §8.5), with the size of the code and its RC operations
//!   (D-718).
//! - `bench-budgets`: the compile-speed budgets of D-1315, D-1316 and D-267,
//!   each read as the median of five rounds, and a failure when one is
//!   missed; `nightly.yml`'s `budgets` job runs it (D-2483, D-2662;
//!   [`bench_budgets`]).
//! - `bench-run`: run-time numbers of the programs under `bench/runtime`
//!   against a baseline (D-718, D-702).
//! - `check-examples`: runs `cheby check` in every example directory and
//!   compares the outcome with the expected one (G6).
//! - `junit-report`: renders nextest's `JUnit` report as one HTML page and as
//!   a Markdown summary, for the CI runs (D-1559; [`junit`]).
//! - `sanitize`: the thread-sanitizer and address-sanitizer jobs of
//!   `nightly.yml` and the jobs of `miri.yml`, step by step, for the workflows
//!   and for local runs (D-721, D-862, D-1322, D-1663).
//! - `tla`: checks the TLA+ models under `docs/models` with TLC at the
//!   pinned version, each check against the outcome its `.cfg` file expects
//!   (D-2367, D-2616, D-2617; [`tla`]).
//! - `model-guard`: fails when a Rust function that a model's `code.toml`
//!   names changed since `--base` and the model's files did not, unless
//!   `reviewed.toml` records the review; CI runs it (D-2668, D-2712 to
//!   D-2715; [`model_guard`]).
//! - `bench-build` (hidden): checks and compiles every function of a
//!   package on `--jobs` threads and prints the times, the bytes of code
//!   and the RC operations; `bench-compile` and `check-determinism` run it
//!   as a child process, since the size of rayon's global pool is fixed
//!   once per process. It uses no build cache (D-975).
//!
//! Every `cheby` a command starts gets one fresh `CHEBY_CACHE` of the
//! `xtask` process ([`cache`]), so no command reads or fills the
//! developer's cache (D-1128).

mod affected;
mod bench;
mod bench_budgets;
mod bench_oqp11;
mod bench_run;
mod browsers;
mod cache;
mod cross_check;
mod decisions;
mod determinism;
mod dist;
mod doctor;
mod examples;
mod junit;
mod lld;
mod model_guard;
mod native_libs;
mod sanitize;
mod test;
mod tla;
mod z3;

// The allocator of `cheby`, the same code (D-890): `bench-compile` checks and
// compiles in this process, so it reads what ships (D-2371).
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
#[path = "../../crates/cheby_rt_exe/src/global.rs"]
mod global;

/// The global allocator. Sanitizer builds keep the system allocator, which
/// the sanitizers intercept (D-721).
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
#[global_allocator]
static GLOBAL: global::Mimalloc = global::Mimalloc;
// `cheby` registers this for idle workers (D-2141). No program runs in this
// process, so here it only keeps the dead-code lint quiet.
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
const _: fn() = global::collect;
// Sanitizer builds still depend on mimalloc; this keeps cargo's
// `unused_dependencies` lint quiet in them.
#[cfg(any(cheby_sanitize = "address", cheby_sanitize = "thread"))]
use libmimalloc_sys as _;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use cheby_bench_gen::{Config, Shape};
use cheby_test_support::{decisions as numbers, repo_root, ui};
use clap::{Parser, Subcommand};

/// The largest seed of `test-std --seed`, 2^53 - 1, the top of the range
/// that `cheby test --seed` takes (D-1980, D-1983).
const MAX_SEED: i64 = 9_007_199_254_740_991;

#[derive(Debug, Parser)]
#[command(name = "cargo xtask")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run every Rust test with cargo-nextest, with one build cache shared
    /// by the run (D-1553, D-1554)
    Test {
        /// Arguments for `cargo nextest run`, after `--workspace --locked`
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the checks of CI that the changed files can fail, and with `--run` run them
    /// (D-1948)
    Affected(affected::Args),
    /// Rewrite goldens of examples, UI tests and LSP tests from the current `cheby`
    Bless {
        /// Only bless tests whose name contains this filter
        filter: Option<String>,
    },
    /// Generate a synthetic benchmark project
    GenBench {
        /// Approximate number of lines; for a `huge_*` shape, the number of
        /// elements of its one literal
        #[arg(long, default_value_t = 100_000)]
        lines: usize,
        /// small, large, deep, wide or generic, or one of the opt-in literal
        /// shapes `huge_list`, `huge_interpolation`, `huge_map` or `huge_tuple`
        #[arg(long, default_value = "small")]
        shape: Shape,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Output directory, which must not exist yet
        #[arg(long)]
        out: PathBuf,
        /// Append a Markdown summary to this file, such as
        /// `$GITHUB_STEP_SUMMARY`
        #[arg(long)]
        summary: Option<PathBuf>,
    },
    /// Check that outputs depend neither on the absolute path nor on the
    /// number of threads (D-264, D-551)
    CheckDeterminism {
        /// Lines per generated project (at least 40k for `large`)
        #[arg(long, default_value_t = 20_000)]
        lines: usize,
        /// Only build the examples and projects whose name contains this
        filter: Option<String>,
    },
    /// Run `cheby check` in every example and compare with the expected
    /// outcome
    CheckExamples,
    /// Check the runtime archive's system-library list against
    /// `rustc --print native-static-libs` and open each recorded file
    /// (D-933, D-943); on Linux, check the stubs' table against the
    /// archive's imports and the host's glibc (D-2758)
    CheckNativeLibs {
        /// The runtime archive whose imports are checked, such as a
        /// release build's; the one `cargo rustc -p cheby_rt_exe` builds
        /// if not given
        #[arg(long)]
        archive: Option<PathBuf>,
    },
    /// List decisions cited in the spec that no test names
    Coverage,
    /// Read, number and check the decision log, and number ADRs (D-1940,
    /// D-1943)
    Decisions(decisions::Args),
    /// Report what is stale or missing: tools, `target/debug/deps`, the grammar's pin,
    /// worktrees and the runtime archive (D-1950)
    Doctor,
    /// Build the release archive of the host's target into `target/dist/` (D-2118)
    Dist(dist::Args),
    /// Build the pinned `lld` for the host into `target/lld/<target>/` (D-2598, D-2603)
    Lld(lld::Args),
    /// Build the pinned Z3 for the host and pack it as its mirror's asset in `target/z3/`
    /// (D-2704, D-2705)
    Z3(z3::Args),
    /// Parse examples and UI tests with tree-sitter-cheby at the pinned
    /// commit and with the compiler parser, and compare
    CrossCheck(cross_check::Args),
    /// Check and run the standard library's own tests, one module at a time
    TestStd {
        /// Only run tests whose full name, `std::<module> "<name>"`, contains this text
        filter: Option<String>,
        /// Build the tests in the release profile, std's code inlined
        /// across its modules
        #[arg(long)]
        release: bool,
        /// The seed of std's properties, a whole number from 0 to 2^53 - 1
        /// (D-1983)
        #[arg(
            long,
            default_value_t = 0,
            allow_negative_numbers = true,
            value_parser = clap::value_parser!(i64).range(0..=MAX_SEED)
        )]
        seed: i64,
        /// Run the tests on this target (D-2286)
        #[arg(long, default_value = "native", value_parser = ["native", "js"])]
        target: String,
        /// The host of `--target js`; `node` without it
        #[arg(long, value_parser = ["node", "bun"])]
        host: Option<String>,
    },
    /// Run some examples, built for `js`, in headless browsers (D-2286)
    TestBrowsers(browsers::Args),
    /// Measure compile speed on generated projects (D-247)
    BenchCompile(bench::Args),
    /// Read the compile-speed budgets as medians of five rounds, and fail on a miss (D-2483,
    /// D-2662)
    BenchBudgets(bench_budgets::Args),
    /// Measure the run time of the programs under `bench/runtime` (D-718)
    BenchRun(Box<bench_run::Args>),
    /// Render nextest's `JUnit` report as an HTML page and a Markdown summary
    /// (D-1559)
    JunitReport(junit::Args),
    /// Run a sanitizer job of nightly.yml or the jobs of miri.yml, or some of
    /// its steps, on the pinned nightly (D-721, D-862, D-1322)
    Sanitize(sanitize::Args),
    /// Check the TLA+ models under `docs/models` with TLC, each against the
    /// outcome its `.cfg` file expects (D-2367, D-2616, D-2617)
    Tla(tla::Args),
    /// Fail when a Rust function a TLA+ model names changed since a commit and
    /// the model did not, unless the change was reviewed (D-2668, D-2712)
    ModelGuard(model_guard::Args),
    /// Check and compile every function of a package and print the front
    /// end's and the back end's times in nanoseconds, the bytes of machine
    /// code and the RC operations of the MIR
    #[command(hide = true)]
    BenchBuild {
        /// Worker threads (default: the available parallelism)
        #[arg(long)]
        jobs: Option<NonZeroUsize>,
        /// The package directory
        dir: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let root = repo_root();
    let result = match cli.command {
        // nextest's own exit status, not this command's (D-1554).
        Cmd::Test { args } => return test::run(&root, &args, &[]),
        Cmd::Affected(args) => affected::run(&root, &args),
        Cmd::Bless { filter } => bless(&root, filter.as_deref()),
        Cmd::GenBench {
            lines,
            shape,
            seed,
            out,
            summary,
        } => gen_bench(&Config { lines, shape, seed }, &out, summary.as_deref()),
        Cmd::CheckDeterminism { lines, filter } => {
            determinism::run(&root, lines, filter.as_deref())
        }
        Cmd::CheckExamples => examples::run(&root),
        Cmd::CheckNativeLibs { archive } => native_libs::run(&root, archive.as_deref()),
        Cmd::Coverage => coverage(&root),
        Cmd::Decisions(args) => decisions::run(&root, &args),
        Cmd::Doctor => doctor::run(&root),
        Cmd::Dist(args) => dist::run(&root, &args),
        Cmd::Lld(args) => lld::run(&root, &args),
        Cmd::Z3(args) => z3::run(&root, &args),
        Cmd::CrossCheck(args) => cross_check::run(&root, &args),
        Cmd::TestStd {
            filter,
            release,
            seed,
            target,
            host,
        } => js_host(&target, host.as_deref())
            .and_then(|js| test_std(filter.as_deref(), release, seed, js)),
        Cmd::TestBrowsers(args) => browsers::run(&root, &args),
        Cmd::BenchCompile(args) => bench::run(&root, &args),
        Cmd::BenchBudgets(args) => bench_budgets::run(&root, &args),
        Cmd::BenchRun(args) => bench_run::run(&root, &args),
        Cmd::JunitReport(args) => junit::run(&root, &args),
        Cmd::Sanitize(args) => sanitize::run(&root, &args),
        Cmd::Tla(args) => tla::run(&root, &args),
        Cmd::ModelGuard(args) => model_guard::run(&root, &args),
        Cmd::BenchBuild { jobs, dir } => bench_build(jobs, &dir),
    };
    cache::finish();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the conformance, UI and LSP harnesses under nextest with
/// `CHEBY_BLESS=1`, through `cargo xtask test` (D-292, D-1553).
fn bless(root: &Path, filter: Option<&str>) -> Result<(), String> {
    let mut args = vec![
        "--no-fail-fast".to_owned(),
        "-E".to_owned(),
        "binary_id(cheby_cli::conformance) | binary_id(cheby_cli::ui) \
         | binary_id(cheby_cli::lsp)"
            .to_owned(),
    ];
    args.extend(filter.map(str::to_owned));
    let status = test::nextest(root, &args, &[("CHEBY_BLESS", "1")])?;
    if status.success() {
        println!("goldens blessed; review the diff like code");
        Ok(())
    } else {
        Err("blessing failed; see the test output above".to_owned())
    }
}

/// Tests the standard library (D-542) and prints the report: a line per
/// test, the modules and tests that did not build with their codes, a
/// block per failure, and the counts per module and in total. Fails when a
/// test failed or did not build, or a std module has a warning (D-1955).
/// With `release`, the tests are built in the release profile. Every
/// test's properties run with `seed` (D-1983). With `js` they run on that
/// host (D-2286).
fn test_std(
    filter: Option<&str>,
    release: bool,
    seed: i64,
    js: Option<cheby_driver::Host>,
) -> Result<(), String> {
    let profile = if release {
        cheby_driver::Profile::Release
    } else {
        cheby_driver::Profile::Debug
    };
    let report =
        cheby_driver::test_std_in(filter, profile, seed, js).map_err(|e| e.message().to_owned())?;
    print!("{}", report.render());
    if report.success() {
        Ok(())
    } else {
        let counts = report.counts();
        let warnings = match report.warnings.len() {
            1 => "1 warning".to_owned(),
            n => format!("{n} warnings"),
        };
        Err(format!(
            "{} std tests failed, {} did not build, and std has {warnings}",
            counts.failed, counts.not_built
        ))
    }
}

/// The host that `--target` and `--host` choose, or `None` for `native`.
fn js_host(target: &str, host: Option<&str>) -> Result<Option<cheby_driver::Host>, String> {
    match (target, host) {
        ("native", None) => Ok(None),
        ("native", Some(_)) => Err("`--host` needs `--target js`".to_owned()),
        (_, Some("bun")) => Ok(Some(cheby_driver::Host::Bun)),
        (_, _) => Ok(Some(cheby_driver::Host::Node)),
    }
}

fn gen_bench(config: &Config, out: &Path, summary: Option<&Path>) -> Result<(), String> {
    if out.exists() {
        return Err(format!("{} already exists; remove it first", out.display()));
    }
    let start = Instant::now();
    let project = cheby_bench_gen::generate(config);
    project
        .write(out)
        .map_err(|e| format!("{}: {e}", out.display()))?;
    let elapsed = start.elapsed();
    let line = format!(
        "generated {} lines ({} bytes) in {} modules, shape `{}`, seed {}, in {:.2} s",
        project.lines(),
        project.bytes(),
        project.modules(),
        config.shape.name(),
        config.seed,
        elapsed.as_secs_f64(),
    );
    println!("{line} -> {}", out.display());
    if let Some(summary) = summary {
        append(summary, &format!("- {line}\n"))?;
    }
    Ok(())
}

/// Checks and compiles every function of the package in `dir` with
/// `jobs` worker threads and prints `<front end ns> <back end ns> <code
/// bytes> <RC operations>`.
fn bench_build(jobs: Option<NonZeroUsize>, dir: &Path) -> Result<(), String> {
    cheby_driver::configure_jobs(jobs).map_err(|e| e.message().to_owned())?;
    let t = cheby_driver::bench_build(dir).map_err(|e| e.message().to_owned())?;
    println!(
        "{} {} {} {}",
        t.front_end.as_nanos(),
        t.back_end.as_nanos(),
        t.code_bytes,
        t.rc_ops
    );
    Ok(())
}

/// `path` made absolute against the current directory.
fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Builds `cheby` with the profile this xtask was built with and returns
/// its path.
fn build_cheby(root: &Path) -> Result<PathBuf, String> {
    build_cheby_profile(root, !cfg!(debug_assertions))
}

/// Builds `cheby`, optimized if `release`, and returns its path. The same
/// cargo invocation builds the runtime archive `libcheby_rt_exe.a` next to
/// it, which `cheby build` links (D-929), so the archive never lags behind
/// the binary.
fn build_cheby_profile(root: &Path, release: bool) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root).args([
        "build",
        "--quiet",
        "--package",
        "cheby_cli",
        "--package",
        "cheby_rt_exe",
    ]);
    if release {
        cmd.arg("--release");
    }
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("cannot build `cheby`".to_owned());
    }
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let name = format!("cheby{}", std::env::consts::EXE_SUFFIX);
    Ok(target
        .join(if release { "release" } else { "debug" })
        .join(name))
}

/// Describes the first difference between two directory trees.
fn compare_trees(a: &Path, b: &Path) -> Result<Option<String>, String> {
    let list = |dir: &Path| -> Result<Vec<PathBuf>, String> {
        let files =
            cheby_test_support::files_with_extension(dir, "cheby").map_err(|e| e.to_string())?;
        files
            .into_iter()
            .map(|f| {
                f.strip_prefix(dir)
                    .map(Path::to_path_buf)
                    .map_err(|e| format!("{}: {e}", f.display()))
            })
            .collect()
    };
    let (files_a, files_b) = (list(a)?, list(b)?);
    if files_a != files_b {
        return Ok(Some("different file lists".to_owned()));
    }
    for file in files_a
        .iter()
        .map(PathBuf::as_path)
        .chain([Path::new("cheby.toml")])
    {
        let read = |dir: &Path| std::fs::read(dir.join(file)).map_err(|e| e.to_string());
        if read(a)? != read(b)? {
            return Ok(Some(format!("{} differs", file.display())));
        }
    }
    Ok(None)
}

fn coverage(root: &Path) -> Result<(), String> {
    let spec = cheby_test_support::files_with_extension(&root.join("docs/spec"), "md")
        .map_err(|e| e.to_string())?;
    let mut cited = std::collections::BTreeSet::new();
    for file in spec {
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        cited.extend(numbers::mentioned_in(&text));
    }
    let mut covered = std::collections::BTreeSet::new();
    for test in ui::all(root)? {
        covered.extend(test.header.decisions);
    }
    // REPL transcripts pin decisions through their header too (D-638).
    let transcripts = root.join("tests/repl");
    for path in cheby_test_support::files_with_extension(&transcripts, "repl")
        .map_err(|e| format!("{}: {e}", transcripts.display()))?
    {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let header = cheby_test_support::repl::Header::of(&text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        covered.extend(header.decisions);
    }
    // So do the language server's golden tests (D-1352).
    for test in cheby_test_support::lsp::case::all(root)? {
        covered.extend(test.header?.decisions);
    }
    let uncovered: Vec<_> = cited.difference(&covered).copied().collect();
    let unknown: Vec<_> = covered.difference(&cited).copied().collect();
    println!(
        "D-number coverage: {}/{} decisions cited in the spec have a test",
        cited.len().saturating_sub(uncovered.len()),
        cited.len()
    );
    print_wrapped("uncovered", &uncovered);
    // Plan-level and tooling decisions may be tested without being cited
    // in the spec, so this is informative only.
    print_wrapped("named by tests but not cited in the spec", &unknown);
    Ok(())
}

fn print_wrapped(label: &str, numbers: &[u32]) {
    if numbers.is_empty() {
        return;
    }
    println!("{label} ({}):", numbers.len());
    for chunk in numbers.chunks(12) {
        let line: Vec<_> = chunk.iter().map(|&n| numbers::format(n)).collect();
        println!("  {}", line.join(" "));
    }
}

fn append(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    //! The command line of `test-std` (D-1983).

    use clap::Parser as _;

    use super::{Cli, Cmd, MAX_SEED, js_host};

    /// The filter, the release flag and the seed of a `test-std` command
    /// line with `args`, or `None` when it does not parse.
    fn test_std(args: &[&str]) -> Option<(Option<String>, bool, i64)> {
        let cli = Cli::try_parse_from(["cargo xtask", "test-std"].iter().chain(args)).ok()?;
        let Cmd::TestStd {
            filter,
            release,
            seed,
            target,
            host,
        } = cli.command
        else {
            panic!("not test-std: {:?}", cli.command);
        };
        assert_eq!(js_host(&target, host.as_deref()), Ok(None));
        Some((filter, release, seed))
    }

    /// `--seed N` sets the seed of std's properties, 0 without it, and takes
    /// a whole number from 0 to 2^53 - 1 (D-1983).
    #[test]
    fn std_tests_take_a_seed() {
        assert_eq!(test_std(&[]), Some((None, false, 0)));
        assert_eq!(
            test_std(&["--seed", "7", "property"]),
            Some((Some("property".to_owned()), false, 7))
        );
        assert_eq!(
            test_std(&["--release", "--seed", "9007199254740991"]),
            Some((None, true, MAX_SEED))
        );
        for wrong in ["9007199254740992", "-1", "random", "1.5", ""] {
            assert_eq!(test_std(&["--seed", wrong]), None, "--seed {wrong}");
        }
    }

    /// `--target js` runs on Node without `--host`, which `native` refuses.
    #[test]
    fn std_tests_take_a_js_host() {
        use cheby_driver::Host;

        assert_eq!(js_host("js", None), Ok(Some(Host::Node)));
        assert_eq!(js_host("js", Some("bun")), Ok(Some(Host::Bun)));
        assert!(js_host("native", Some("node")).is_err());
    }

    /// A negative seed is read as the flag's value and reports the range,
    /// as `cheby test --seed -3` does (D-2002), not as an unknown flag.
    #[test]
    fn a_negative_seed_reports_the_range() {
        let error = Cli::try_parse_from(["cargo xtask", "test-std", "--seed", "-1"]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        assert!(
            error
                .to_string()
                .contains("-1 is not in 0..=9007199254740991"),
            "{error}"
        );
    }
}
