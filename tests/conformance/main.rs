//! Conformance harness: runs every example in `docs/examples/` with the
//! `cheby` binary and compares its output and exit code with the goldens
//! next to it (D-275, docs/plan/testing.md §1).
//!
//! An example whose `test.toml` sets `skip-run` is only checked with
//! `cheby check` (D-282). Its result is pending, never an unexpected
//! pass, until its milestone (see `Example::check_only_expectation`).
//! Expected-fail tracking follows `tests/milestone` (see
//! `cheby_test_support::milestone`). With `CHEBY_BLESS=1`, set by
//! `cargo xtask bless`, goldens of examples at or before the milestone in
//! progress are rewritten instead of compared, unless the exit code
//! changes (see `bless_example`).
//!
//! Each example also gets a second trial, `<name>::test`, that runs
//! `cheby test --no-failure-file` in its directory and requires exit code
//! 0. The flag keeps a failing property from writing `cheby.failures` into
//! `docs/examples/` (D-1828), and after its trials the harness fails when
//! any example's directory holds that file, whichever run wrote it. It has no
//! goldens, so blessing never writes anything for it. It follows the
//! example's milestone like the run, except that a failure before the
//! milestone is pending, never required, and that a `skip-run` example's
//! trial stays pending until the harness can give `cheby test` the
//! example's fixture (see [`test_expectation`]).
//!
//! Strict runs (D-544): `CHEBY_MILESTONE` overrides `tests/milestone`,
//! `CHEBY_PENDING=require` makes a failing pending trial a failure unless
//! the file `CHEBY_PENDING_ALLOW` names lists it, and every `cheby` runs
//! with `CHEBY_RT_POISON=1` (see `cheby_test_support::milestone`). The
//! trials that D-445 and D-472 keep pending at every milestone are
//! [`Expectation::Tolerated`] and stay report-only, and so are the trials
//! of a milestone later than `tests/milestone` that the override made
//! pending (`Setting::expectation`).
//!
//! Thread variants (D-722, `cheby_test_support::threads`): the run trial
//! and the `::test` trial of every example that is run also run as
//! `<name>@threads=1`, `<name>@threads=2`, `<name>::test@threads=1` and
//! `<name>::test@threads=2`, with `CHEBY_THREADS` set after the example's
//! `env` file and after `CHEBY_RT_POISON`. The base trials remove
//! `CHEBY_THREADS` from the child's environment. A `CHEBY_THREADS=N` in
//! the harness's own environment adds the variants `<name>@threads=N`
//! and `<name>::test@threads=N` when N is neither 1 nor 2, and a value
//! that is not a whole number of at least 1 stops the harness with status
//! 2; the harness prints the thread counts it runs. A variant has its base
//! trial's expectation and goldens; blessing writes goldens from the base
//! trial only, so the variants are ignored when `CHEBY_BLESS=1`. A
//! `skip-run` example gets no variants. Every trial may start several
//! scheduler threads, so `.config/nextest.toml` gives each one
//! `threads-required = 2` (D-722, D-1555). `CHEBY_HARNESS_SCALE` multiplies
//! the timeout (`cheby_test_support::process`).
//!
//! Timing examples (D-725, D-888, D-1555): every run trial and `::test`
//! trial of an example whose `test.toml` sets `timing = true`, at every
//! variant, the base trial and its `@aot` trial included, is in nextest's
//! test group `timing`, where it runs with no other test beside it, so the
//! real-time waits of 009, 013 and 019 do not compete with other trials.
//! `.config/nextest.toml` names the examples, and the harness prints them
//! next to its thread counts; `the_timing_examples_are_the_three_of_d725`
//! keeps the two lists equal. D-725 orders the trials, the `cheby`
//! processes; the tests inside one `cheby test` still run in parallel
//! (D-723). The harness makes one `libtest_mimic` run, and the pending
//! summary follows it (D-288, D-1556).
//!
//! The naive-counting variant (D-718, D-853): the run
//! trial and the `::test` trial of every example that is run also run as
//! `<name>@rc=naive` and `<name>::test@rc=naive`, with `CHEBY_RC=naive`
//! (D-746) and `CHEBY_THREADS` removed, with the base trial's expectation
//! and goldens, so every example must give the same output under naive
//! counting as under Perceus. Every other trial removes `CHEBY_RC`, so
//! neither the example's `env` file nor the developer's shell changes
//! how it counts. Blessing ignores the variant, as it ignores the thread
//! variants.
//!
//! The executable (D-1025, `cheby_test_support::aot`): every example that
//! is run, not `skip-run`, gets one more trial, `<name>@aot`, listed after
//! its other trials. In the example's directory it runs `cheby
//! --color=never build -o <tmp>/<name>` with the base trial's child
//! environment, into a fresh temporary directory of its own that is
//! removed at the end, so no trial writes into `docs/examples/`. A failed
//! build fails the trial with the build's status and standard error, and
//! nothing runs: that is the result of a program `cheby build` cannot
//! build yet (constants: a "not available yet" tool error,
//! D-924). `cheby build` links the runtime archive next to `cheby`, which
//! `cargo build -p cheby_rt_exe` builds and nextest does not: build
//! it first. No trial skips because the archive is missing or stale; the
//! build's tool error is then the result (D-929, D-930). Then the trial runs `<tmp>/<name>` with the example's `args`,
//! `stdin` and `env`, the example's directory as working directory
//! (D-415), once per thread variant of the run trials (`CHEBY_THREADS`
//! unset, 1, 2 and the harness's extra count), with `CHEBY_RT_POISON=1`
//! and `CHEBY_RC` removed; `@rc=naive` and the `::test` trials stay on the
//! JIT. Each run is compared with the example's goldens, standard error as
//! the build's followed by the executable's (022's warning comes from the
//! build), and the first mismatch is reported with its variant. The build
//! and each run get the scaled timeout of their own. The trial's milestone
//! is M3 for an example of M3 or earlier and the example's own otherwise,
//! so `CHEBY_MILESTONE=M4 CHEBY_PENDING=require` checks M3's exit
//! criterion. It runs in the `timing` group of a `timing` example (D-725,
//! D-888), is never blessed, and is ignored under `CHEBY_BLESS=1` (D-853).
//!
//! The release profile (D-3196): every example that is run also has the
//! trials `<name>@release` and `<name>::test@release`, which add
//! `--release` to the base trials' commands, and `<name>@aot@release`, the
//! `@aot` trial of an executable that `cheby build --release` built. They
//! expect what the debug trials do, since a program does the same in both
//! profiles (D-1771), and nothing blesses them. Their milestone is M6 or the
//! example's, whichever is later. On JS the bundle trial builds with
//! `--release`.
//!
//! Builds for other platforms (D-3197, `cheby_test_support::cross`): every
//! example that is run and has no C code has a trial
//! `<name>@cross=<platform>` for each platform, which builds it with `cheby
//! build --platform` and leaves the executable in the directory that
//! `CHEBY_CROSS_BUILD` names, and a trial `<name>@cross-run=<host>` for each
//! platform as the host, which runs what that host left for this platform
//! in the directory that `CHEBY_CROSS_RUN` names, as the `@aot` trial runs
//! its own. Without the variable they are ignored. So are the builds for
//! Windows where `CHEBY_WINDOWS_LIBS` names no libraries for it, and the
//! runs of a pair that was not built. CI's jobs `cross-build` and
//! `cross-run` run them. Their milestone is M6 too.
//!
//! JS (D-2286, `cheby_test_support::js`): every example that is run also has
//! the trials `<name>@js` and `<name>::test@js`, which run `cheby run
//! --target js` and `cheby test --target js` on `node`, or on the host that
//! `CHEBY_JS_HOST` names, and expect what the base trials do. A third,
//! `<name>::bundle@js`, builds the example with `--bundle` and with `--release
//! --bundle --minify` and runs each file on that host. An example
//! whose `test.toml` gives a `native-only` reason has none. They are never
//! blessed, and they are ignored where the host is missing.
//!
//! The HTTP fixture (D-1027, `cheby_test_support::http_fixture`): every
//! trial that passes the example's `args` or `env`, a run trial at every
//! variant and the `@aot` trial's build and runs, takes them from
//! `Example::run_args`, which replaces `{http_fixture}` with the URL of the
//! one server this process runs for the example's `site/`, started on first
//! use on a port the operating system chooses, so a harness run's trials
//! share it. Any other `{…}` word there fails the trial. An example
//! without the placeholder starts no server.
//!
//! Git dependencies (D-1889, `cheby_test_support::git_fixture`): a trial of
//! an example with a `cheby.lock` makes the fixture repositories, fetches
//! from them into a cache of its own, and then runs as any other.
//!
//! Sessions (D-1892, `cheby_test_support::session`): an example that serves,
//! 030, is `skip-run`, since no plain run of it ends. Its trial
//! `<name>@session` makes its database, serves the requests of `session` with
//! `cheby run` and with an executable, and compares the responses with
//! `expected.session`. It needs SQLite's header and library.
//!
//! The cache (D-959, `cheby_test_support::cache`): the harness creates one
//! fresh owner-only directory in the system's temporary directory when it
//! starts and gives it to every child, `cheby` or an executable, as
//! `CHEBY_CACHE`, overriding the developer's own value, after the example's
//! `env`. It deletes the directory when the run ends, also after failing
//! trials, and prints its path next to the thread counts. With
//! `CHEBY_TEST_KEEP_CACHE=<absolute directory>` it uses that directory
//! instead, creating it owner-only if needed, and never deletes it, so two
//! runs share one cache (D-1144).
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Duration;

use cheby_driver::Platform;
use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::cross::{self, Exchange};
use cheby_test_support::example::{self, Example};
use cheby_test_support::git_fixture::Repositories;
use cheby_test_support::js::{self, JsHost};
use cheby_test_support::milestone::{Expectation, Milestone, Setting, Verdicts};
use cheby_test_support::threads::{self, Variant};
use cheby_test_support::ui::{RELEASE_FLAG, RELEASE_MILESTONE, release_trial_name};
use cheby_test_support::{aot, bless_enabled, golden, process, repo_root, session};
use libtest_mimic::{Arguments, Trial};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
/// Before `CHEBY_HARNESS_SCALE` (D-722).
const TIMEOUT: Duration = Duration::from_secs(60);

/// How one trial starts its processes: the thread variant, the timeout of
/// each process, and the harness's cache (D-959).
#[derive(Debug, Clone)]
struct Run {
    variant: Variant,
    timeout: Duration,
    cache: Arc<HarnessCache>,
}

fn main() -> ExitCode {
    let args = Arguments::from_args();
    let root = repo_root();
    let setup = Setting::read(&root).and_then(|m| {
        Ok((
            m,
            example::all(&root)?,
            Verdicts::from_env()?,
            process::scaled_timeout(TIMEOUT)?,
            threads::with_rc_naive(threads::variants()?),
            // D-959: one fresh cache for every child of this process,
            // deleted when `main` and the last trial that holds it are
            // done, whatever the trials' results.
            Arc::new(HarnessCache::create("conformance")?),
            JsHost::from_env()?,
        ))
    });
    let (current, examples, verdicts, timeout, variants, cache, js) = match setup {
        Ok(setup) => setup,
        Err(message) => {
            eprintln!("conformance harness: {message}");
            return ExitCode::from(2);
        }
    };
    let bless = bless_enabled();
    // So that a thread count the harness does not run cannot pass
    // unnoticed (D-722); the naive-counting variant is listed last (D-718).
    eprintln!(
        "conformance harness: CHEBY_THREADS of the run trials: {}",
        threads::describe(&variants)
    );
    let serial_names = example::serial_names(&examples).join(", ");
    if !serial_names.is_empty() {
        eprintln!(
            "conformance harness: run alone, in nextest's `timing` group (D-725, D-1555): \
             {serial_names}"
        );
    }
    eprintln!("conformance harness: {}", cache.describe());
    if let Err(reason) = &js {
        eprintln!("conformance harness: the `@js` trials are ignored: {reason}");
    }
    let mut trials: Vec<Trial> = examples
        .iter()
        .flat_map(|ex| example_trials(ex, current, &verdicts, bless, timeout, &variants, &cache))
        .collect();
    for ex in &examples {
        if ex.config.skip_run || ex.config.native_only.is_some() {
            continue;
        }
        let run = Run {
            variant: Variant::Unset,
            timeout,
            cache: Arc::clone(&cache),
        };
        let host = js.as_ref().ok().copied();
        let ignored = bless || host.is_none();
        trials.extend(
            js_trials(ex, host.unwrap_or(JsHost::Node), current, &verdicts, &run)
                .map(|trial| trial.with_ignored_flag(ignored)),
        );
    }
    let release = Run {
        variant: Variant::Unset,
        timeout,
        cache: Arc::clone(&cache),
    };
    for ex in examples.iter().filter(|ex| !ex.config.skip_run) {
        trials.extend(
            release_trials(ex, current, &verdicts, aot::variants(&variants), &release)
                .map(|trial| trial.with_ignored_flag(bless)),
        );
    }
    match cross_trials(&examples, current, &verdicts, &variants, &release) {
        Ok(cross) => trials.extend(cross),
        Err(message) => {
            eprintln!("conformance harness: {message}");
            return ExitCode::from(2);
        }
    }
    let list = args.list;
    let conclusion = libtest_mimic::run(&args, trials);
    verdicts.report("examples");
    let written = if list {
        Vec::new()
    } else {
        failure_files(&root)
    };
    if !written.is_empty() {
        for path in &written {
            eprintln!(
                "conformance harness: {} exists; the trials pass `--no-failure-file`, so remove it \
                 (D-1828)",
                path.display()
            );
        }
        return ExitCode::FAILURE;
    }
    conclusion.exit_code()
}

/// The `cheby.failures` files in the examples' directories, sorted. The
/// `::test` trials pass `--no-failure-file`, so there should be none
/// (D-1828).
fn failure_files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root.join("docs/examples")) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("cheby.failures"))
        .filter(|path| path.exists())
        .collect();
    found.sort();
    found
}

/// The run and `::test` trials of `ex`, at every variant, then its `@aot`
/// trial. A `skip-run` example is only checked, and its `::test` trial
/// stays pending, so it runs once, as the base trial, and has no `@aot`
/// trial.
fn example_trials(
    ex: &Example,
    current: Setting,
    verdicts: &Verdicts,
    bless: bool,
    timeout: Duration,
    variants: &[Variant],
    cache: &Arc<HarnessCache>,
) -> Vec<Trial> {
    let run_variants: &[Variant] = if ex.config.skip_run {
        &[Variant::Unset]
    } else {
        variants
    };
    let mut trials: Vec<Trial> = run_variants
        .iter()
        .flat_map(|&variant| {
            let run = Run {
                variant,
                timeout,
                cache: Arc::clone(cache),
            };
            // Variants share the base trial's goldens, which only the base
            // trial blesses.
            let ignored = bless && !variant.is_base();
            [
                run_trial(ex.clone(), current, verdicts.clone(), bless, run.clone()),
                test_trial(ex.clone(), current, verdicts.clone(), run),
            ]
            .map(|trial| {
                if ignored {
                    trial.with_ignored_flag(true)
                } else {
                    trial
                }
            })
        })
        .collect();
    if ex.has_session() {
        let base = Run {
            variant: Variant::Unset,
            timeout,
            cache: Arc::clone(cache),
        };
        trials.push(session_trial(
            ex.clone(),
            current,
            verdicts.clone(),
            bless,
            base,
        ));
    }
    if !ex.config.skip_run {
        let base = Run {
            variant: Variant::Unset,
            timeout,
            cache: Arc::clone(cache),
        };
        trials.push(aot_trial(
            ex.clone(),
            current,
            verdicts.clone(),
            bless,
            aot::variants(variants),
            base,
        ));
    }
    trials
}

/// The trial `<name>@aot` (D-1025, `cheby_test_support::aot`): build the
/// example once into a fresh temporary directory, then run the executable
/// at every thread variant in `variants`, each compared with the goldens.
/// It is never blessed, so it is ignored under `CHEBY_BLESS=1` (D-853).
fn aot_trial(
    ex: Example,
    current: Setting,
    verdicts: Verdicts,
    bless: bool,
    variants: Vec<Variant>,
    base: Run,
) -> Trial {
    let milestone = aot::milestone(ex.config.milestone);
    let expectation = current.expectation(milestone);
    let name = aot::trial_name(&ex.name);
    Trial::test(name.clone(), move || {
        let result = check_executable(&ex, &[], &variants, &base);
        verdicts.judge(&name, milestone, expectation, result)?;
        Ok(())
    })
    .with_kind(expectation.kind())
    .with_ignored_flag(bless)
}

/// The trials of the release profile (D-3196): the run and `::test` trials
/// of `ex` with `--release`, and its `@aot` trial of a release build, at
/// `variants`.
fn release_trials(
    ex: &Example,
    current: Setting,
    verdicts: &Verdicts,
    variants: Vec<Variant>,
    run: &Run,
) -> [Trial; 3] {
    let milestone = ex.config.milestone.max(RELEASE_MILESTONE);
    [
        later_trial(
            release_trial_name(&ex.name),
            milestone,
            current,
            verdicts,
            {
                let (ex, run) = (ex.clone(), run.clone());
                move || check_run(&ex, &[RELEASE_FLAG], &run)
            },
        ),
        later_trial(
            release_trial_name(&format!("{}::test", ex.name)),
            milestone,
            current,
            verdicts,
            {
                let (ex, run) = (ex.clone(), run.clone());
                move || check_tests(&ex, &[RELEASE_FLAG], &run)
            },
        ),
        later_trial(
            release_trial_name(&aot::trial_name(&ex.name)),
            milestone,
            current,
            verdicts,
            {
                let (ex, run) = (ex.clone(), run.clone());
                move || check_executable(&ex, &[RELEASE_FLAG], &variants, &run)
            },
        ),
    ]
}

/// A trial of `milestone` that `check` decides.
fn later_trial(
    name: String,
    milestone: Milestone,
    current: Setting,
    verdicts: &Verdicts,
    check: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Trial {
    let expectation = current.expectation(milestone);
    let verdicts = verdicts.clone();
    Trial::test(name.clone(), move || {
        verdicts.judge(&name, milestone, expectation, check())?;
        Ok(())
    })
    .with_kind(expectation.kind())
}

/// The `@cross` and `@cross-run` trials of `examples` (D-3197,
/// `cheby_test_support::cross`). The pairs that are off are ignored here,
/// and nowhere else.
///
/// # Errors
///
/// A variable that names a relative path, and a host that is no platform.
fn cross_trials(
    examples: &[Example],
    current: Setting,
    verdicts: &Verdicts,
    variants: &[Variant],
    run: &Run,
) -> Result<Vec<Trial>, String> {
    let build = Exchange::from_env(cross::BUILD_ENV)?;
    let runs = Exchange::from_env(cross::RUN_ENV)?;
    let Some(here) = Platform::host() else {
        return Ok(Vec::new());
    };
    let libs = std::env::var_os(cross::WINDOWS_LIBS_ENV).map(PathBuf::from);
    let mut trials = Vec::new();
    for other in Platform::ALL {
        let builds = !other.is_windows() || cross::has_windows_libs(libs.as_deref(), other.name());
        let handed = runs
            .as_ref()
            .is_some_and(|exchange| exchange.has(other.name(), here.name()));
        if build.is_some() && !builds {
            eprintln!("conformance harness: no builds for {other}: no libraries of Microsoft");
        }
        if runs.is_some() && !handed {
            eprintln!("conformance harness: {other} built nothing for {here}");
        }
        for ex in examples.iter().filter(|ex| ex.runs_from_elsewhere()) {
            let milestone = ex.config.milestone.max(RELEASE_MILESTONE);
            let trial = |name, check: Check, on: bool| {
                later_trial(name, milestone, current, verdicts, check).with_ignored_flag(!on)
            };
            let (example, base, exchange) = (ex.clone(), run.clone(), build.clone());
            trials.push(trial(
                cross::build_trial_name(&ex.name, other.name()),
                Box::new(move || {
                    let exchange = exchange.ok_or("CHEBY_CROSS_BUILD is not set")?;
                    build_for(&example, here, other, &exchange, &base)
                }),
                build.is_some() && builds,
            ));
            let (example, base, exchange) = (ex.clone(), run.clone(), runs.clone());
            let variants = aot::variants(variants);
            trials.push(trial(
                cross::run_trial_name(&ex.name, other.name()),
                Box::new(move || {
                    let exchange = exchange.ok_or("CHEBY_CROSS_RUN is not set")?;
                    run_from(&example, other, here, &exchange, &variants, &base)
                }),
                handed,
            ));
        }
    }
    Ok(trials)
}

/// What a trial runs.
type Check = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// Builds `ex` on `host` for `platform` and hands the executable over.
fn build_for(
    ex: &Example,
    host: Platform,
    platform: Platform,
    exchange: &Exchange,
    base: &Run,
) -> Result<(), String> {
    let (host, platform) = (host.name(), platform.name());
    exchange.clear(host, platform, &ex.name)?;
    let out_dir = FreshDir::create(&format!("cheby-cross-{}", ex.name))?;
    let executable = out_dir.path().join(&ex.name);
    let output = executable.to_string_lossy().into_owned();
    let env = ex.run_args(&ex.goldens()?)?.env;
    let args = ["build", "--platform", platform, "-o", &output];
    let build = cheby(&ex.dir, &args, &env, None, base)?;
    if !aot::built(&build) {
        return Err(format!(
            "`cheby build --platform {platform}` failed ({})\nstdout:\n{}\nstderr:\n{}",
            build.describe_status(),
            build.stdout,
            build.stderr
        ));
    }
    exchange.put(host, platform, &ex.name, &executable, &build)
}

/// Runs the executable of `ex` that `host` built for `here` at each of
/// `variants`.
fn run_from(
    ex: &Example,
    host: Platform,
    here: Platform,
    exchange: &Exchange,
    variants: &[Variant],
    base: &Run,
) -> Result<(), String> {
    let out_dir = FreshDir::create(&format!("cheby-cross-run-{}", ex.name))?;
    let executable = out_dir.path().join(&ex.name);
    let build = exchange.take(host.name(), here.name(), &ex.name, &executable)?;
    run_executable(ex, &executable, variants, base, |_| Ok(build))
}

/// Builds the example with `cheby build -o` and `flags` into a temporary
/// directory that is removed at the end, and runs the executable at each of
/// `variants`.
fn check_executable(
    ex: &Example,
    flags: &[&str],
    variants: &[Variant],
    base: &Run,
) -> Result<(), String> {
    // Per trial, so no trial writes into `docs/examples/` and two trials
    // never share an output; dropped, with the executable, at the end.
    let out_dir = FreshDir::create(&format!("cheby-aot-{}", ex.name))?;
    let executable = out_dir.path().join(&ex.name);
    let output = executable.to_string_lossy().into_owned();
    let args = [&["build"], flags, &["-o", &output]].concat();
    // The base trial's child environment, with the example's `env`.
    run_executable(ex, &executable, variants, base, |env| {
        cheby(&ex.dir, &args, env, None, base)
    })
}

/// Runs `build` with the example's environment, then `executable` at each of
/// `variants`, and compares with the goldens (`aot::check`).
fn run_executable(
    ex: &Example,
    executable: &Path,
    variants: &[Variant],
    base: &Run,
    build: impl FnOnce(&[(String, String)]) -> Result<process::RunOutput, String>,
) -> Result<(), String> {
    let goldens = ex.goldens()?;
    let expected_stdout = goldens
        .stdout
        .as_deref()
        .ok_or("missing expected.stdout; record it with `cargo xtask bless`")?;
    let expected = aot::Expected {
        stdout: expected_stdout,
        stderr: goldens.stderr.as_deref().unwrap_or(""),
        exit: goldens.exit.unwrap_or(0),
    };
    let stdin = goldens.stdin.as_deref().map(str::as_bytes);
    // D-1027: `{http_fixture}` expanded, for the build's environment too.
    let run_args = ex.run_args(&goldens)?;
    aot::check(
        &expected,
        variants,
        || build(&run_args.env),
        |variant| {
            let mut cmd = Command::new(executable);
            cmd.args(&run_args.args).current_dir(&ex.dir);
            child_env(&mut cmd, &run_args.env, variant, base);
            process::run(cmd, stdin, base.timeout)
        },
    )
}

/// The trials `<name>@js` and `<name>::test@js` (D-2286), the base trials on
/// the JS host `host`, and `<name>::bundle@js` ([`check_bundles`]).
fn js_trials(
    ex: &Example,
    host: JsHost,
    current: Setting,
    verdicts: &Verdicts,
    run: &Run,
) -> [Trial; 3] {
    let milestone = js::milestone(ex.config.milestone);
    let expectation = current.expectation(milestone);
    let trial = |name: String, check: fn(&Example, JsHost, &Run) -> Result<(), String>| {
        let (ex, verdicts, run) = (ex.clone(), verdicts.clone(), run.clone());
        Trial::test(name.clone(), move || {
            let result = check(&ex, host, &run);
            verdicts.judge(&name, milestone, expectation, result)?;
            Ok(())
        })
        .with_kind(expectation.kind())
    };
    [
        trial(js::trial_name(&ex.name), |ex, host, run| {
            check_run(ex, &host.flags(), run)
        }),
        trial(
            js::trial_name(&format!("{}::test", ex.name)),
            |ex, host, run| check_tests(ex, &host.flags(), run),
        ),
        trial(
            js::trial_name(&format!("{}::bundle", ex.name)),
            check_bundles,
        ),
    ]
}

/// The flags of the bundles that [`check_bundles`] builds: a development
/// build in one file, and what a program is shipped as.
const BUNDLES: [&[&str]; 2] = [&["--bundle"], &["--release", "--bundle", "--minify"]];

/// Builds the example as one file, plain and minified (D-2256, D-2257), runs
/// each on `host` and compares the result with the goldens. Standard error is
/// the build's followed by the program's, as for an executable.
fn check_bundles(ex: &Example, host: JsHost, run: &Run) -> Result<(), String> {
    let goldens = ex.goldens()?;
    let run_args = ex.run_args(&goldens)?;
    for flags in BUNDLES {
        let label = flags.join(" ");
        let dir = FreshDir::create(&format!("cheby-bundle-{}", ex.name))?;
        let bundle = dir.path().join(format!("{}.mjs", ex.name));
        let output = bundle.to_string_lossy().into_owned();
        let args = [&["build", "--target", "js", "-o", &output], flags].concat();
        let out = aot::build_then_run(
            || cheby(&ex.dir, &args, &run_args.env, None, run),
            || {
                let mut cmd = Command::new(host.name());
                cmd.arg(&bundle).args(&run_args.args).current_dir(&ex.dir);
                child_env(&mut cmd, &run_args.env, run.variant, run);
                let stdin = goldens.stdin.as_deref().map(str::as_bytes);
                process::run(cmd, stdin, run.timeout)
            },
        )?;
        matches_goldens(&goldens, &out).map_err(|e| format!("`{label}`: {e}"))?;
    }
    Ok(())
}

/// The trial that runs the example and compares its output with the
/// goldens, or blesses them; or only checks a `skip-run` example.
fn run_trial(ex: Example, current: Setting, verdicts: Verdicts, bless: bool, run: Run) -> Trial {
    let expectation = ex.check_only_expectation(current);
    let name = run.variant.trial_name(&ex.name);
    Trial::test(name.clone(), move || {
        let result = if bless && expectation != Expectation::Fail {
            bless_example(&ex, &run)
        } else {
            check_example(&ex, &run)
        };
        verdicts.judge(&name, ex.config.milestone, expectation, result)?;
        Ok(())
    })
    .with_kind(expectation.kind())
}

/// What the harness expects of the example's `test` blocks. An example
/// whose `test` blocks pass before its milestone is not an error: its
/// tests may need nothing of that milestone, or it may have none. So
/// before the milestone a result is pending, as for a `skip-run` example
/// (D-445). At the milestone it is pending too, and after it `cheby test`
/// must pass (D-288).
///
/// A `skip-run` example's tests need its fixture as much as its run does.
/// The harness gives `cheby test` the repositories of git dependencies
/// ([`with_dependencies`]), so an example with a session has the usual
/// expectation. Any other `skip-run` example's trial is always pending.
///
/// Both kinds of "pending before the milestone" are tolerated: a strict run
/// (D-544) requires the trial only at its milestone and after it.
fn test_expectation(ex: &Example, current: Setting) -> Expectation {
    if ex.config.skip_run && !ex.has_session() {
        return Expectation::Tolerated;
    }
    match current.expectation(ex.config.milestone) {
        Expectation::Fail => Expectation::Tolerated,
        other => other,
    }
}

/// The trial that runs `cheby test` in the example's directory, with no
/// fixture (see [`test_expectation`]).
fn test_trial(ex: Example, current: Setting, verdicts: Verdicts, run: Run) -> Trial {
    let expectation = test_expectation(&ex, current);
    let name = run.variant.trial_name(&format!("{}::test", ex.name));
    Trial::test(name.clone(), move || {
        let result = check_tests(&ex, &[], &run);
        verdicts.judge(&name, ex.config.milestone, expectation, result)?;
        Ok(())
    })
    .with_kind(expectation.kind())
}

/// Runs `cheby test` with `flags` in the example's directory. It must pass.
fn check_tests(ex: &Example, flags: &[&str], run: &Run) -> Result<(), String> {
    let run = with_dependencies(ex, run)?;
    let args = [&["test", "--no-failure-file"], flags].concat();
    let out = cheby(&ex.dir, &args, &[], None, &run)?;
    match out.status {
        Some(0) => Ok(()),
        _ => Err(format!(
            "`cheby test` failed ({})\nstdout:\n{}\nstderr:\n{}",
            out.describe_status(),
            out.stdout,
            out.stderr
        )),
    }
}

/// `run` with the git dependencies of `ex` downloaded from the fixture
/// repositories (D-1889): into a cache of its own, so that no other trial's
/// result depends on whether they are. An example without any keeps `run`.
fn with_dependencies(ex: &Example, run: &Run) -> Result<Run, String> {
    if !ex.has_git_dependencies() {
        return Ok(run.clone());
    }
    let cache = HarnessCache::create_with("conformance-dependencies", None)?;
    Repositories::create()?.cheby(Path::new(CHEBY), "fetch", &ex.dir, cache.path())?;
    Ok(Run {
        cache: Arc::new(cache),
        ..run.clone()
    })
}

/// The trial `<name>@session` of an example that serves (D-1892): its
/// `setup` module makes a database, then `cheby run` and the executable that
/// `cheby build` made each serve the session's requests, and are stopped.
/// Blessing writes `cheby.lock` and `expected.session` again.
fn session_trial(
    ex: Example,
    current: Setting,
    verdicts: Verdicts,
    bless: bool,
    run: Run,
) -> Trial {
    let milestone = ex.config.milestone;
    let expectation = current.expectation(milestone);
    let name = format!("{}@session", ex.name);
    Trial::test(name.clone(), move || {
        let result = check_session(&ex, &run, bless && expectation != Expectation::Fail);
        verdicts.judge(&name, milestone, expectation, result)?;
        Ok(())
    })
    .with_kind(expectation.kind())
}

fn check_session(ex: &Example, run: &Run, bless: bool) -> Result<(), String> {
    if bless {
        let cache = FreshDir::create("cheby-bless-lock")?;
        Repositories::create()?.cheby(Path::new(CHEBY), "update", &ex.dir, cache.path())?;
    }
    let run = with_dependencies(ex, run)?;
    let read = |name: &str| golden::read(&ex.dir.join(name));
    let requests = read("session")?.ok_or("missing session")?;
    let tmp = FreshDir::create("cheby-session")?;
    let executable = tmp.path().join("server").to_string_lossy().into_owned();
    succeeds(&ex.dir, &["build", "-o", &executable], &[], &run)?;
    let setup = format!(
        "{}::setup",
        ex.name
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches('_')
    );
    let mut responses = Vec::new();
    for served in ["run", "executable"] {
        let database = tmp.path().join(format!("{served}.db"));
        let url = (
            "DATABASE_URL".to_owned(),
            format!("sqlite:{}", database.display()),
        );
        succeeds(&ex.dir, &["run", &setup], std::slice::from_ref(&url), &run)?;
        let answers = session::run(&requests, |port| {
            let mut cmd = if served == "run" {
                let mut cmd = Command::new(CHEBY);
                cmd.args(["--color=never", "run"]);
                cmd
            } else {
                Command::new(&executable)
            };
            let env = [url, ("PORT".to_owned(), port.to_string())];
            cmd.current_dir(&ex.dir);
            child_env(&mut cmd, &env, run.variant, &run);
            cmd
        })
        .map_err(|e| format!("{served}: {e}"))?;
        responses.push((served, answers));
    }
    if bless && let Some((_, answers)) = responses.first() {
        golden::write(&ex.dir.join("expected.session"), answers, true)?;
    }
    let expected = read("expected.session")?
        .ok_or("missing expected.session; record it with `cargo xtask bless`")?;
    for (served, answers) in responses {
        golden::compare(&format!("session of the {served}"), &expected, &answers)?;
    }
    Ok(())
}

/// Runs `cheby`, which must succeed.
fn succeeds(dir: &Path, args: &[&str], env: &[(String, String)], run: &Run) -> Result<(), String> {
    let out = cheby(dir, args, env, None, run)?;
    match out.status {
        Some(0) => Ok(()),
        _ => Err(format!(
            "`cheby {}` failed ({})\n{}",
            args.join(" "),
            out.describe_status(),
            out.stderr
        )),
    }
}

/// Runs the example and compares the result with its goldens.
fn check_example(ex: &Example, run: &Run) -> Result<(), String> {
    if ex.config.skip_run {
        let out = cheby(&ex.dir, &["check"], &[], None, &with_dependencies(ex, run)?)?;
        return match out.status {
            Some(0) => Ok(()),
            _ => Err(format!(
                "`cheby check` failed ({})\n{}",
                out.describe_status(),
                out.stderr
            )),
        };
    }
    check_run(ex, &[], run)
}

/// Runs the example with the flags `flags` of `cheby run` and compares the
/// result with its goldens.
fn check_run(ex: &Example, flags: &[&str], run: &Run) -> Result<(), String> {
    let goldens = ex.goldens()?;
    let out = run_example(ex, &goldens, flags, run)?;
    matches_goldens(&goldens, &out)
}

/// Compares what a run of an example gave with its goldens.
fn matches_goldens(goldens: &example::Goldens, out: &process::RunOutput) -> Result<(), String> {
    let expected_stdout = goldens
        .stdout
        .as_deref()
        .ok_or("missing expected.stdout; record it with `cargo xtask bless`")?;
    let expected_exit = goldens.exit.unwrap_or(0);
    if out.status != Some(expected_exit) {
        return Err(format!(
            "expected exit code {expected_exit}, got {}\nstderr:\n{}",
            out.describe_status(),
            out.stderr
        ));
    }
    golden::compare("stdout", expected_stdout, &out.stdout)?;
    golden::compare(
        "stderr",
        goldens.stderr.as_deref().unwrap_or(""),
        &out.stderr,
    )
}

/// Runs the example and records its output as the new goldens.
fn bless_example(ex: &Example, run: &Run) -> Result<(), String> {
    if ex.config.skip_run {
        return check_example(ex, run);
    }
    let goldens = ex.goldens()?;
    let out = run_example(ex, &goldens, &[], run)?;
    let exit = out
        .status
        .ok_or_else(|| format!("cannot bless: the example {}", out.describe_status()))?;
    // An exit code that changes is almost always a toolchain failure, such
    // as a command that is not implemented yet, not a new expected result.
    // Blessing it would replace good goldens with an error message (D-445).
    let expected_exit = goldens.exit.unwrap_or(0);
    if exit != expected_exit {
        return Err(format!(
            "cannot bless: expected exit code {expected_exit}, got {exit}; \
             edit expected.exit by hand if the change is intended\nstderr:\n{}",
            out.stderr
        ));
    }
    golden::write(&ex.dir.join("expected.stdout"), &out.stdout, true)?;
    golden::write(&ex.dir.join("expected.stderr"), &out.stderr, false)?;
    let exit_text = if exit == 0 {
        String::new()
    } else {
        format!("{exit}\n")
    };
    golden::write(&ex.dir.join("expected.exit"), &exit_text, false)
}

fn run_example(
    ex: &Example,
    goldens: &example::Goldens,
    flags: &[&str],
    run: &Run,
) -> Result<process::RunOutput, String> {
    // D-1027: `{http_fixture}` expanded; every trial of this process shares
    // the one server of the example's `site/`.
    let run_args = ex.run_args(goldens)?;
    // Program arguments follow `--`, so they are never taken for a module
    // path or a flag of `cheby run`.
    let mut args = vec!["run"];
    args.extend(flags);
    if !run_args.args.is_empty() {
        args.push("--");
        args.extend(run_args.args.iter().map(String::as_str));
    }
    cheby(
        &ex.dir,
        &args,
        &run_args.env,
        goldens.stdin.as_deref().map(str::as_bytes),
        run,
    )
}

fn cheby(
    dir: &Path,
    args: &[&str],
    env: &[(String, String)],
    stdin: Option<&[u8]>,
    run: &Run,
) -> Result<process::RunOutput, String> {
    let mut cmd = Command::new(CHEBY);
    // `--color=never` keeps goldens plain even if the environment forces
    // color (`CLICOLOR_FORCE`), and the example's own `env` cannot undo it.
    cmd.arg("--color=never").args(args).current_dir(dir);
    child_env(&mut cmd, env, run.variant, run);
    process::run(cmd, stdin, run.timeout)
}

/// The environment of every child, `cheby` or an example's executable:
/// after the example's `env`, freed objects are poisoned, so a
/// reference-count mistake stops the program where it happens (D-544),
/// and `variant` sets or removes `CHEBY_THREADS` (D-722) and `CHEBY_RC`
/// (D-853); the example's `env` cannot undo either. Last, `CHEBY_CACHE`
/// names the harness's own cache (D-959), whatever the developer's
/// environment or the example's `env` says.
fn child_env(cmd: &mut Command, env: &[(String, String)], variant: Variant, run: &Run) {
    threads::apply(cmd, &threads::child_env(env, variant));
    run.cache.apply(cmd);
}
