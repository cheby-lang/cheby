//! The trials of builds for other platforms (D-3197, D-3246,
//! `cheby_test_support::cross`).

use std::path::{Path, PathBuf};

use cheby_driver::Platform;
use cheby_test_support::aot;
use cheby_test_support::cache::FreshDir;
use cheby_test_support::cross::{self, Exchange};
use cheby_test_support::example::Example;
use cheby_test_support::milestone::{Setting, Verdicts};
use cheby_test_support::process::RunOutput;
use cheby_test_support::threads::Variant;
use cheby_test_support::ui::{RELEASE_FLAG, RELEASE_MILESTONE, release_trial_name};
use libtest_mimic::Trial;

use super::{Run, cheby, later_trial, run_executable};

/// The `@cross`, `@cross@release` and `@cross-run` trials of `examples` (D-3197,
/// `cheby_test_support::cross`). The pairs that are off are ignored here,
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
            let (example, base, exchange) = (ex.clone(), run.clone(), build.clone());
            trials.push(trial(
                cross::build_trial_name(&ex.name, other.name()),
                Box::new(move || {
                    let exchange = exchange.ok_or("CHEBY_CROSS_BUILD is not set")?;
                    build_for(&example, here, other, &exchange, &base)
                }),
                build.is_some() && builds,
            ));
            let (example, base, exchange) = (ex.clone(), run.clone(), build.clone());
            trials.push(trial(
                release_trial_name(&cross::build_trial_name(&ex.name, other.name())),
                Box::new(move || {
                    let exchange = exchange.ok_or("CHEBY_CROSS_BUILD is not set")?;
                    release_for(&example, here, other, &exchange, &base)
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

/// Builds `ex` on `host` for `platform` and hands the executable over, with
/// its parts.
fn build_for(
    ex: &Example,
    host: Platform,
    platform: Platform,
    exchange: &Exchange,
    base: &Run,
) -> Result<(), String> {
    exchange.clear(host.name(), platform.name(), &ex.name)?;
    let out_dir = FreshDir::create(&format!("cheby-cross-{}", ex.name))?;
    let executable = out_dir.path().join(&ex.name);
    let build = build(ex, platform, &[], &executable, base)?;
    exchange.put_parts(host.name(), platform.name(), &ex.name, &executable)?;
    exchange.put(host.name(), platform.name(), &ex.name, &executable, &build)
}

/// Builds `ex` in the release profile on `host` for `platform` and hands its
/// parts over (D-3246). No job runs it, so the executable stays here.
fn release_for(
    ex: &Example,
    host: Platform,
    platform: Platform,
    exchange: &Exchange,
    base: &Run,
) -> Result<(), String> {
    let name = release_trial_name(&ex.name);
    exchange.clear(host.name(), platform.name(), &name)?;
    let out_dir = FreshDir::create(&format!("cheby-cross-release-{}", ex.name))?;
    // The name of the file is in an executable for macOS, so it is one for
    // every host.
    let executable = out_dir.path().join(&ex.name);
    build(ex, platform, &[RELEASE_FLAG], &executable, base)?;
    exchange.put_parts(host.name(), platform.name(), &name, &executable)
}

/// Builds `ex` for `platform` with `flags` as `executable`, and returns what
/// `cheby build` printed.
fn build(
    ex: &Example,
    platform: Platform,
    flags: &[&str],
    executable: &Path,
    base: &Run,
) -> Result<RunOutput, String> {
    let output = executable.to_string_lossy().into_owned();
    let env = ex.run_args(&ex.goldens()?)?.env;
    let platform = platform.name();
    let args = [&["build", "--platform", platform, "-o", &output], flags].concat();
    let build = cheby(&ex.dir, &args, &env, None, base)?;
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
