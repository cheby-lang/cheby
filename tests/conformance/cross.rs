//! The trials of builds for other platforms (D-3197, D-3246, D-3259,
//! D-3275, `cheby_test_support::cross`).

use std::path::{Path, PathBuf};
use std::process::Command;

use cheby_driver::Platform;
use cheby_test_support::aot;
use cheby_test_support::cache::FreshDir;
use cheby_test_support::cross::{self, Build, Exchange};
use cheby_test_support::example::Example;
use cheby_test_support::milestone::{POISON_ENV, Setting, Verdicts};
use cheby_test_support::process::{self, RunOutput};
use cheby_test_support::threads::Variant;
use cheby_test_support::ui::RELEASE_MILESTONE;
use libtest_mimic::Trial;

use super::{CHEBY, Run, child_env, later_trial, run_executable};

/// The `@cross` trials of each [`Build`] of `examples` and their `@cross-run`
/// trials (D-3197, `cheby_test_support::cross`). The pairs that are off are ignored here,
/// and nowhere else.
///
/// # Errors
///
/// A variable that names a relative path, and a host that is no platform.
pub(super) fn trials(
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
            for kind in Build::of(&ex.name) {
                let (example, base, exchange) = (ex.clone(), run.clone(), build.clone());
                trials.push(trial(
                    kind.name(&cross::build_trial_name(&ex.name, other.name())),
                    Box::new(move || {
                        let exchange = exchange.ok_or("CHEBY_CROSS_BUILD is not set")?;
                        build_for(&example, kind, here, other, &exchange, &base)
                    }),
                    build.is_some() && builds,
                ));
            }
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

/// Makes the build `kind` of `ex` on `host` for `platform` and hands its parts
/// over (D-3246). A job runs the debug build, so that hands the executable over
/// too.
fn build_for(
    ex: &Example,
    kind: Build,
    host: Platform,
    platform: Platform,
    exchange: &Exchange,
    base: &Run,
) -> Result<(), String> {
    let name = kind.name(&ex.name);
    let (from, to) = (host.name(), platform.name());
    exchange.clear(from, to, &name)?;
    let out_dir = FreshDir::create(&format!("cheby-cross-{name}"))?;
    // The name of the file is in an executable for macOS, so it is one for
    // every build and host.
    let file = out_dir.path().join(&ex.name);
    if kind == Build::DefaultOutput {
        cross::copy_package(&ex.dir, &file)?;
        build(ex, kind, &file, platform, &[], base)?;
        return exchange.put_package(from, to, &name, &file);
    }
    let output = file.to_string_lossy();
    let mut flags = vec!["-o", &*output];
    flags.extend(kind.flag());
    let built = build(ex, kind, &ex.dir, platform, &flags, base)?;
    exchange.put_parts(from, to, &name, &file)?;
    if kind == Build::Debug {
        exchange.put(from, to, &name, &file, &built)?;
    }
    Ok(())
}

/// Makes the build `kind` of `ex` in `dir`, its own directory or a copy, for
/// `platform` with `flags`, and returns what `cheby build` printed.
///
/// The debug build runs, so it has the checks of every trial's
/// `CHEBY_RT_POISON=1` (D-544), which are code in the executable. The others are
/// only compared, so they are what a user's `cheby build` writes (D-3276).
fn build(
    ex: &Example,
    kind: Build,
    dir: &Path,
    platform: Platform,
    flags: &[&str],
    base: &Run,
) -> Result<RunOutput, String> {
    let env = ex.run_args(&ex.goldens()?)?.env;
    let platform = platform.name();
    let args = [&["build", "--platform", platform], flags].concat();
    let mut command = Command::new(CHEBY);
    command.arg("--color=never").args(&args).current_dir(dir);
    child_env(&mut command, &env, base.variant, base);
    if kind != Build::Debug {
        command.env(POISON_ENV, "0");
    }
    let build = process::run(command, None, base.timeout)?;
    if !aot::built(&build) {
        return Err(format!(
            "`cheby build --platform {platform}` failed ({})\nstdout:\n{}\nstderr:\n{}",
            build.describe_status(),
            build.stdout,
            build.stderr
        ));
    }
    Ok(build)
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
