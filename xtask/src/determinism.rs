//! `cargo xtask check-determinism` (D-264, D-551, docs/plan/testing.md §6).
//!
//! 1. The benchmark generator: each shape is generated into two different
//!    directories and the trees are compared (D-291).
//!    The `huge_*` shapes (one literal of [`HUGE_ELEMENTS`] computed
//!    elements of each kind) are generated too, so that the continuations
//!    lowering splits a large literal into (D-720, D-780) are compared.
//! 2. The compiler: every example and a generated project of each shape is
//!    copied under two different absolute paths and built in each, once
//!    with `--jobs 1` and once with the default number of threads. Each
//!    build is
//!    - `cheby check` (constants evaluated, `Roots::Constants`), and
//!    - `xtask bench-build`, which checks and compiles every function of
//!      the package (`Roots::AllFunctions`),
//!
//!    both with `CHEBY_DUMP_DIR` set, so the driver writes the interface
//!    encodings (`iface/`), the MIR dumps (`mir/`), the CLIF dump
//!    (`clif.txt`) and the constants' debug texts (`consts.txt`) (plan
//!    §4.5). The commands' exit status and output are recorded too. The
//!    two dump trees must be identical byte for byte.
//! 3. The cache (D-972): each build writes a fresh cache of its own, under
//!    its own absolute path. Its `cheby check` writes it with
//!    `CHEBY_DUMP_DIR` set, which bypasses reads and still writes (D-965);
//!    for a runnable example, its `cheby build` (item 4) and a `cheby run`
//!    with the example's arguments, environment and input
//!    ([`example::Example::run_args`]: 031 against the HTTP fixture,
//!    D-1027), and for an example with tests, a `cheby test`, write into
//!    the same cache, so code, tests, std, constant, warm-facts, reuse-line
//!    and C object records (020), and the release profile's code records
//!    and std's export record, join the comparison. The runs' and tests'
//!    exit status and output are recorded beside the dumps and compared
//!    with them. The two caches' `v1/blob/` and `v1/rec/` trees must be
//!    identical byte for byte, with no exception; `v1/hint/` is left out.
//!    The summary line names the commands that wrote into the cache, in the
//!    order `check, build, build --release, build --debug-info, run,
//!    test`.
//! 4. Executables (D-934): every runnable example (one whose `test.toml`
//!    has no `skip-run`, [`must_build`]) is also built with
//!    `cheby build -o <dir>/<example>` and
//!    `cheby build --release -o <dir>/<example>` (design T16, [`PROFILES`])
//!    from each of the two copies, into the build's cache, with the same
//!    basename. Every one of them must build, and each profile's two
//!    executables must be identical byte for byte (D-1164, D-934): a refusal
//!    of a runnable example, even one "not available yet" (D-924) or a
//!    compile error, fails the check like any other failure of
//!    `cheby build`. On macOS the `.dSYM`s beside them must be identical too
//!    ([`compare_dsyms`], D-2926), and on Windows the PDBs ([`compare_pdbs`],
//!    D-3213). The release builds write std's export record into the
//!    caches (design T15), and the record the first build's lookup log names
//!    must be in both caches, the same byte for byte
//!    ([`compare_export_records`]). There is no list: an example joins the
//!    moment its `skip-run` goes. Examples with `skip-run` are only
//!    checked, never built into executables.
//!    The runtime archive is built with `cheby` ([`crate::build_cheby`],
//!    D-929). The second build of an example without C code names this host
//!    with `--platform`, and the first does not (D-3249): that is the part of
//!    the same bytes from every host (D-2491) that one host can compare. The
//!    rest is `cargo xtask same-bytes`.
//!    [`PROFILES`] has a third entry, the debug build with `--debug-info`
//!    (D-3259), whose executable also holds the types, the locals and the
//!    debuggers' formatters.
//! 5. JavaScript (D-3274): every runnable example whose `test.toml` has no
//!    `native-only` is also built with `cheby build --target js` in the forms
//!    of [`JS_BUILDS`] from each of the two copies. Every one must build. The
//!    modules, declarations and source maps are written beside the dumps and
//!    compared with them, byte for byte. These builds have one cache for each
//!    of the two paths, [`JS_CACHE`], which all examples share: std's modules are
//!    compiled once for each path, and not again for every example, which
//!    would take most of the time. The two caches are compared at the end.
//! 6. The warm rebuild (D-972, D-268): once the two caches are compared,
//!    every example is checked again with `cheby check` on the first
//!    build's cache and copy, and a runnable example is run again with
//!    `cheby run`, each without `CHEBY_DUMP_DIR`, so they read the cache.
//!    Their exit status, standard output and standard error must equal the
//!    first build's cold ones. D-1283: a constant's value is
//!    compared through its cache entry. Every `const` lookup of the warm
//!    commands (`CHEBY_CACHE_LOG`, D-1224) must hit, so each value the warm
//!    commands use is the entry the cold build wrote, which item 3 compared
//!    byte for byte; and the program's output, which prints what it uses,
//!    must equal the cold run's. After the warm commands the first cache
//!    must still equal the second byte for byte. A warm command never
//!    prints the port of 031's fixture, and nothing here compares it
//!    (D-1027).
//!
//! Projects are built a few at a time on threads of their own; the
//! examples that wait for real time (`timing` in `test.toml`, D-725) are
//! built afterwards, one at a time. The lines are printed in the projects'
//! order.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_bench_gen::{Config, Shape};
use cheby_test_support::cross::copy_tree;
use cheby_test_support::example;

/// The two builds of each project: a label, the directory the project is
/// copied into (a different absolute path each time) and `--jobs`.
const BUILDS: [(&str, &str, Option<usize>); 2] =
    [("a", "a", Some(1)), ("b", "b/nested/deeper", None)];

/// The elements of each `huge_*` project (D-720's literal kinds, kept out
/// of `--lines`): large enough that lowering splits every kind into
/// several continuations (D-780), whose numbers and split points must not
/// depend on the path or on `--jobs` (D-264), yet small enough to build
/// in seconds.
const HUGE_ELEMENTS: usize = 2_000;

/// How long one `cheby run` or `cheby test` of an example may take, before
/// `CHEBY_HARNESS_SCALE` (D-722).
const RUN_TIMEOUT: Duration = Duration::from_secs(600);

pub(crate) fn run(root: &Path, lines: usize, filter: Option<&str>) -> Result<(), String> {
    let base = root.join("target/determinism");
    if base.exists() {
        std::fs::remove_dir_all(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    }
    let (projects, mut failures) = generate(&base, lines)?;

    // The compiler.
    let cheby = crate::build_cheby(root)?;
    let xtask = std::env::current_exe().map_err(|e| format!("cannot find xtask itself: {e}"))?;
    let mut all = Vec::new();
    for ex in example::all(root)? {
        if filter.is_none_or(|f| ex.name.contains(f)) {
            all.push(Project::of_example(&ex)?);
        }
    }
    all.extend(
        projects
            .into_iter()
            .filter(|(name, _)| filter.is_none_or(|f| name.contains(f)))
            .map(|(name, dir)| Project::shape(name, dir)),
    );
    let ctx = Ctx {
        base: &base,
        cheby: &cheby,
        xtask: &xtask,
    };
    let mut compared: usize = 0;
    let mut executables: usize = 0;
    let mut js: usize = 0;
    let mut warm: usize = 0;
    for outcome in build_all(&ctx, &all)? {
        for line in &outcome.lines {
            println!("{line}");
        }
        compared = compared.saturating_add(1);
        executables = executables.saturating_add(outcome.executables);
        js = js.saturating_add(outcome.js);
        warm = warm.saturating_add(outcome.warm);
        failures = failures.saturating_add(outcome.failures);
    }
    if js > 0 {
        match compare_caches(&base, JS_CACHE)? {
            Ok(files) => println!("ok    javascript: cache, {files} blobs and records identical"),
            Err(diff) => {
                failures = failures.saturating_add(1);
                println!("FAIL  javascript: cache {diff}");
            }
        }
    }
    println!(
        "compiler artifacts: {compared} projects built with --jobs 1 and the default from two \
         paths into two fresh caches; interfaces, MIR, CLIF, constants, command output and the \
         caches' blobs and records compared"
    );
    println!(
        "executables: {executables} executables of runnable examples, debug, release and debug \
         with full debug info, built twice with `cheby build` from two paths into two fresh caches under one basename, once \
         with this host as `--platform` where no C code is in them; \
         executables or refusals and std's export records compared"
    );
    println!(
        "javascript: {js} builds of runnable examples, half of them from each path; modules, \
         declarations and source maps compared"
    );
    println!(
        "warm: {warm} examples run again warm; exit status, outputs and constant values equal \
         the cold build's"
    );
    match failures {
        0 => Ok(()),
        n => Err(format!("{n} outputs are not deterministic")),
    }
}

/// What the builds of every project share.
#[derive(Debug)]
struct Ctx<'a> {
    /// `target/determinism`.
    base: &'a Path,
    /// The `cheby` under test.
    cheby: &'a Path,
    /// This `xtask`, for `bench-build`.
    xtask: &'a Path,
}

/// A project the compiler builds twice: an example or a generated shape.
#[derive(Debug)]
struct Project {
    name: String,
    dir: PathBuf,
    /// Whether it is an example, which the warm rebuild runs again.
    example: bool,
    /// A runnable example's run (D-1164): built with `cheby build` and run
    /// with `cheby run`.
    run: Option<Run>,
    /// The host, where the second of the two builds of an executable names
    /// it with `--platform` (D-3249).
    named: Option<cheby_driver::Platform>,
    /// Whether an example has tests, which `cheby test` runs.
    tests: bool,
    /// Whether the example waits for real time (D-725): built after the
    /// others, one at a time.
    timing: bool,
}

/// How a runnable example runs: its standard input, and its arguments and
/// environment with `{http_fixture}` expanded (D-1027).
#[derive(Debug)]
struct Run {
    stdin: Option<String>,
    args: example::RunArgs,
    /// Whether it also runs on JavaScript, and so is built for `js` (D-3274).
    js: bool,
}

impl Project {
    /// The project of `ex`. A runnable example's `{http_fixture}` resolves
    /// to this process's one server for its `site/` (D-1027), which both
    /// builds and the warm run share, so their arguments are equal.
    fn of_example(ex: &example::Example) -> Result<Self, String> {
        let run = if must_build(ex) {
            let goldens = ex.goldens()?;
            Some(Run {
                args: ex.run_args(&goldens)?,
                stdin: goldens.stdin,
                js: ex.config.native_only.is_none(),
            })
        } else {
            None
        };
        Ok(Self {
            name: ex.name.clone(),
            dir: ex.dir.clone(),
            example: true,
            run,
            named: cheby_driver::Platform::host().filter(|_| ex.runs_from_elsewhere()),
            tests: has_tests(ex)?,
            timing: ex.config.timing,
        })
    }

    /// A generated shape's project: checked and built, never run.
    const fn shape(name: String, dir: PathBuf) -> Self {
        Self {
            name,
            dir,
            example: false,
            run: None,
            named: None,
            tests: false,
            timing: false,
        }
    }

    /// The commands that write into each build's cache, in the summary's
    /// order.
    fn commands(&self) -> Vec<&'static str> {
        let mut out = vec!["check"];
        if self.run.is_some() {
            out.extend(["build", "build --release", "build --debug-info", "run"]);
        }
        if self.tests {
            out.push("test");
        }
        out
    }
}

/// Whether `ex` has a `test` block: a line of a source that starts with
/// `test "` (`cheby fmt` puts every test at the top level, unindented).
fn has_tests(ex: &example::Example) -> Result<bool, String> {
    for source in ex.sources()? {
        let text =
            std::fs::read_to_string(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        if text.lines().any(|line| line.starts_with("test \"")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What the builds of one project printed and counted.
#[derive(Debug, Default)]
struct Outcome {
    lines: Vec<String>,
    failures: usize,
    executables: usize,
    /// The forms of JavaScript that both copies were built in.
    js: usize,
    warm: usize,
}

impl Outcome {
    fn ok(&mut self, mut line: String) {
        line.insert_str(0, "ok    ");
        self.lines.push(line);
    }

    fn fail(&mut self, mut line: String) {
        self.failures = self.failures.saturating_add(1);
        line.insert_str(0, "FAIL  ");
        self.lines.push(line);
    }
}

/// Builds every project, a few at a time on threads of their own, then the
/// ones that wait for real time one at a time (D-725), and returns their
/// outcomes in the projects' order.
fn build_all(ctx: &Ctx<'_>, all: &[Project]) -> Result<Vec<Outcome>, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, PoisonError};

    let slots: Mutex<Vec<Option<Result<Outcome, String>>>> =
        Mutex::new(all.iter().map(|_| None).collect());
    let store = |i: usize, outcome: Result<Outcome, String>| {
        let mut slots = slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.get_mut(i) {
            *slot = Some(outcome);
        }
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4));
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(project) = all.get(i) else {
                        break;
                    };
                    if !project.timing {
                        store(i, build_project(ctx, project));
                    }
                }
            });
        }
    });
    for (i, project) in all.iter().enumerate() {
        if project.timing {
            store(i, build_project(ctx, project));
        }
    }
    slots
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter()
        .zip(all)
        .map(|(slot, project)| slot.unwrap_or_else(|| Err(format!("{}: not built", project.name))))
        .collect()
}

/// Builds `project` twice (module documentation, items 2 to 4), compares
/// the two builds, and runs an example again warm (item 5).
fn build_project(ctx: &Ctx<'_>, project: &Project) -> Result<Outcome, String> {
    let name = project.name.as_str();
    let base = ctx.base;
    let mut outcome = Outcome::default();
    for (label, top, jobs) in BUILDS {
        let copy = base.join(top).join(name);
        copy_tree(&project.dir, &copy)?;
        let out = base.join("out").join(label).join(name);
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        // A fresh cache of its own, under the build's own path (D-972).
        let cache = cache_dir(base, top, name);
        let check = cheby_command(ctx.cheby, &cache, jobs, &["check"]);
        record(
            check,
            &copy,
            &out.join("check"),
            &out.join("check.out"),
            true,
        )?;
        // Its standard output is the build's times.
        let mut build = Command::new(ctx.xtask);
        build.arg("bench-build").args(jobs_args(jobs)).arg(&copy);
        record(build, &copy, &out.join("all"), &out.join("all.out"), false)?;
        if let Some(run) = &project.run {
            let host = project.named.filter(|_| label == BUILDS[1].0);
            for profile in PROFILES {
                build_executable(
                    ctx.cheby, &copy, &cache, base, profile, label, name, jobs, host,
                )?;
            }
            if run.js {
                let cache = cache_dir(base, top, JS_CACHE);
                build_js(ctx.cheby, &copy, &cache, &out, name, jobs, &mut outcome)?;
            }
            let cmd = run_command(ctx.cheby, &cache, jobs, run);
            record_output(cmd, &copy, run.stdin.as_deref(), &out.join("run.out"))?;
        }
        if project.tests {
            // No run writes `cheby.failures` into the copy (D-1828).
            let cmd = cheby_command(ctx.cheby, &cache, jobs, &["test", "--no-failure-file"]);
            record_output(cmd, &copy, None, &out.join("test.out"))?;
        }
    }
    if project.run.is_some() {
        for profile in PROFILES {
            match compare_executables(base, profile, name)? {
                Ok(what) => {
                    outcome.executables = outcome.executables.saturating_add(1);
                    outcome.ok(format!("{name}: {what}"));
                }
                Err(diff) => outcome.fail(format!("{name}: {diff}")),
            }
        }
        match compare_export_records(base, name)? {
            Ok(what) => outcome.ok(format!("{name}: {what}")),
            Err(diff) => outcome.fail(format!("{name}: {diff}")),
        }
    }
    let a = base.join("out/a").join(name);
    let b = base.join("out/b").join(name);
    match compare_dumps(&a, &b)? {
        None => outcome.ok(format!("{name}: {} files identical", count_files(&a)?)),
        Some(diff) => outcome.fail(format!("{name}: {diff}")),
    }
    let commands = project.commands().join(", ");
    match compare_caches(base, name)? {
        Ok(files) => outcome.ok(format!(
            "{name}: cache, {files} blobs and records identical ({commands})"
        )),
        Err(diff) => outcome.fail(format!("{name}: cache {diff} ({commands})")),
    }
    if project.example {
        warm_again(ctx, project, &mut outcome)?;
    }
    Ok(outcome)
}

/// Item 6: `project`, an example, checked again and, if it is runnable,
/// run again on the first build's copy and cache, without
/// `CHEBY_DUMP_DIR`. Their exit status and outputs must equal the first
/// build's cold ones, and every constant lookup must hit
/// (D-1283, module documentation).
fn warm_again(ctx: &Ctx<'_>, project: &Project, outcome: &mut Outcome) -> Result<(), String> {
    let name = project.name.as_str();
    let [(label, top, jobs), _] = BUILDS;
    let copy = ctx.base.join(top).join(name);
    let cache = cache_dir(ctx.base, top, name);
    let cold = ctx.base.join("out").join(label).join(name);
    let warm = ctx.base.join("warm").join(name);
    std::fs::create_dir_all(&warm).map_err(|e| format!("{}: {e}", warm.display()))?;
    let mut differences = Vec::new();

    let mut check = cheby_command(ctx.cheby, &cache, jobs, &["check"]);
    let log = warm.join("check.log");
    check.env("CHEBY_CACHE_LOG", &log);
    let text = record_output(check, &copy, None, &warm.join("check.out"))?;
    differences.extend(warm_difference(
        "check",
        &cold.join("check.out"),
        &text,
        &log,
    )?);
    let what = match &project.run {
        Some(run) => {
            let mut cmd = run_command(ctx.cheby, &cache, jobs, run);
            let log = warm.join("run.log");
            cmd.env("CHEBY_CACHE_LOG", &log);
            let text = record_output(cmd, &copy, run.stdin.as_deref(), &warm.join("run.out"))?;
            differences.extend(warm_difference("run", &cold.join("run.out"), &text, &log)?);
            "warm run"
        }
        None => "warm check",
    };
    // What the warm commands wrote, if anything, is what a cold build
    // writes: the first cache still equals the second.
    if let Err(diff) = compare_caches(ctx.base, name)? {
        differences.push(format!("after the warm commands, cache {diff}"));
    }
    if differences.is_empty() {
        outcome.warm = 1;
        outcome.ok(format!(
            "{name}: {what} equals the cold build (exit, stdout, stderr, constants)"
        ));
    } else {
        outcome.fail(format!(
            "{name}: {what} differs from the cold build: {}",
            differences.join("; ")
        ));
    }
    Ok(())
}

/// How the warm `command`'s record `text` differs from the cold record
/// `cold`, and which constant lookups its log `log` says missed; `None`
/// when it does not.
fn warm_difference(
    command: &str,
    cold: &Path,
    text: &str,
    log: &Path,
) -> Result<Option<String>, String> {
    let cold_text =
        std::fs::read_to_string(cold).map_err(|e| format!("{}: {e}", cold.display()))?;
    if cold_text != text {
        let at = cold_text
            .lines()
            .zip(text.lines())
            .position(|(c, w)| c != w)
            .unwrap_or_else(|| cold_text.lines().count().min(text.lines().count()));
        let line = |t: &str| t.lines().nth(at).unwrap_or("<end>").to_owned();
        return Ok(Some(format!(
            "`cheby {command}` differs at line {}: cold `{}`, warm `{}`",
            at.saturating_add(1),
            line(&cold_text),
            line(text)
        )));
    }
    // A command that looked nothing up writes no log.
    let lines = std::fs::read_to_string(log).unwrap_or_default();
    let missed: Vec<&str> = lines
        .lines()
        .filter(|l| l.starts_with("const ") && l.ends_with(" miss"))
        .collect();
    Ok((!missed.is_empty()).then(|| {
        format!(
            "`cheby {command}` evaluated constants again: {}",
            missed.join(", ")
        )
    }))
}

/// `cheby <args>` with `cache` and `jobs`, reading no dump directory and
/// writing no lookup log unless the caller sets one. On Windows it finds
/// the C compiler and Microsoft's libraries, which `cheby run` needs for
/// the C code of example 020 (D-3169).
fn cheby_command(cheby: &Path, cache: &Path, jobs: Option<usize>, args: &[&str]) -> Command {
    let mut cmd = Command::new(cheby);
    cmd.args(jobs_args(jobs))
        .arg("--color=never")
        .args(args)
        .env("CHEBY_CACHE", cache)
        .env_remove("CHEBY_CACHE_LOG")
        .env_remove("CHEBY_DUMP_DIR")
        .envs(crate::link_env::of_run().iter().cloned());
    cmd
}

/// `cheby run` of a runnable example, with its arguments after `--` and
/// its environment, as the conformance harness runs it.
fn run_command(cheby: &Path, cache: &Path, jobs: Option<usize>, run: &Run) -> Command {
    let mut cmd = cheby_command(cheby, cache, jobs, &["run"]);
    if !run.args.args.is_empty() {
        cmd.arg("--").args(&run.args.args);
    }
    for (key, value) in &run.args.env {
        cmd.env(key, value);
    }
    cmd
}

/// Runs `cmd` in `dir` with `stdin`, writes its exit status, standard
/// output and standard error to `log` in [`record`]'s form, and returns
/// that text.
fn record_output(
    mut cmd: Command,
    dir: &Path,
    stdin: Option<&str>,
    log: &Path,
) -> Result<String, String> {
    cmd.current_dir(dir);
    let timeout = cheby_test_support::process::scaled_timeout(RUN_TIMEOUT)?;
    let out = cheby_test_support::process::run(cmd, stdin.map(str::as_bytes), timeout)?;
    let text = format!(
        "exit: {:?}{}\n--- stdout\n{}--- stderr\n{}",
        out.status,
        if out.timed_out { " (timed out)" } else { "" },
        out.stdout,
        out.stderr
    );
    std::fs::write(log, &text).map_err(|e| format!("{}: {e}", log.display()))?;
    Ok(text)
}

/// D-972: compares the two builds' caches of `name`, their blobs and
/// records byte for byte (hints are left out). `Ok(files)` when they are
/// identical, `Err` with the first difference otherwise.
fn compare_caches(base: &Path, name: &str) -> Result<Result<usize, String>, String> {
    let [(_, top_a, _), (_, top_b, _)] = BUILDS;
    let mut files: usize = 0;
    for kind in ["v1/blob", "v1/rec"] {
        let a = cache_dir(base, top_a, name).join(kind);
        let b = cache_dir(base, top_b, name).join(kind);
        files = files.saturating_add(count_files(&a)?);
        if let Some(diff) = compare_dumps(&a, &b)? {
            return Ok(Err(format!("{kind}: {diff}")));
        }
    }
    Ok(Ok(files))
}

/// The profiles a runnable example's executables are built in (D-934,
/// design T16): the directory of the profile's executables under the base
/// and the flags `cheby build` gets.
const PROFILES: [Profile; 3] = [
    Profile {
        dir: "exe",
        flags: &[],
    },
    RELEASE,
    Profile {
        dir: "exe-debug-info",
        flags: &["--debug-info"],
    },
];

const RELEASE: Profile = Profile {
    dir: "exe-release",
    flags: &["--release"],
};

/// A profile of [`PROFILES`].
#[derive(Clone, Copy, Debug)]
struct Profile {
    dir: &'static str,
    flags: &'static [&'static str],
}

/// Where the executable of `name` built in `profile` under `label` goes:
/// one directory per profile and build, one basename, the example's name
/// (D-934's basename is an input).
fn executable_path(base: &Path, profile: Profile, label: &str, name: &str) -> PathBuf {
    base.join(profile.dir).join(label).join(name).join(name)
}

/// The record of the executable build of `name` in `profile` under
/// `label`: its status and standard error.
fn executable_log(base: &Path, profile: Profile, label: &str, name: &str) -> PathBuf {
    base.join(profile.dir)
        .join(label)
        .join(format!("{name}.build"))
}

/// The `CHEBY_CACHE_LOG` of the executable build of `name` in `profile`
/// under `label`, which names the keys it looked up.
fn executable_cache_log(base: &Path, profile: Profile, label: &str, name: &str) -> PathBuf {
    base.join(profile.dir)
        .join(label)
        .join(format!("{name}.cache-log"))
}

/// `cheby build -o <executable>` in `profile` in `copy` (D-934), with the
/// build's cache `cache` (module documentation, item 3), recording its
/// status and standard error.
#[expect(
    clippy::too_many_arguments,
    reason = "the build's project, cache, place and settings"
)]
fn build_executable(
    cheby: &Path,
    copy: &Path,
    cache: &Path,
    base: &Path,
    profile: Profile,
    label: &str,
    name: &str,
    jobs: Option<usize>,
    platform: Option<cheby_driver::Platform>,
) -> Result<(), String> {
    let exe = executable_path(base, profile, label, name);
    let dir = exe.parent().unwrap_or(base);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let out = Command::new(cheby)
        .args(jobs_args(jobs))
        .args(["--color=never", "build"])
        .args(profile.flags)
        .args(platform.map(|platform| format!("--platform={platform}")))
        .arg("-o")
        .arg(&exe)
        .current_dir(copy)
        .env("CHEBY_CACHE", cache)
        .env(
            "CHEBY_CACHE_LOG",
            executable_cache_log(base, profile, label, name),
        )
        .env_remove("CHEBY_DUMP_DIR")
        .env_remove("CHEBY_RELEASE_OFF")
        .envs(crate::link_env::of_run().iter().cloned())
        .output()
        .map_err(|e| format!("cannot run `cheby build`: {e}"))?;
    let text = format!(
        "exit: {:?}\n--- stdout\n{}--- stderr\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let log = executable_log(base, profile, label, name);
    std::fs::write(&log, text).map_err(|e| format!("{}: {e}", log.display()))
}

/// The forms that an example is built for `js` in (D-3274): the directory of the
/// form's files beside the dumps, the end of the output's name, and the flags.
const JS_BUILDS: [(&str, &str, &[&str]); 3] = [
    ("js", "", &[]),
    ("js-release", "", &["--release", "--source-maps"]),
    (
        "js-bundle",
        ".mjs",
        &["--release", "--bundle", "--minify", "--source-maps"],
    ),
];

/// The name of the cache of the builds for `js` from one path, where the other
/// caches have the name of a project.
const JS_CACHE: &str = "js";

/// Module documentation, item 5: `copy` built for `js` in each of
/// [`JS_BUILDS`] into `out`, where [`compare_dumps`] finds the files and the
/// commands' output. A build that does not succeed fails `outcome`.
fn build_js(
    cheby: &Path,
    copy: &Path,
    cache: &Path,
    out: &Path,
    name: &str,
    jobs: Option<usize>,
    outcome: &mut Outcome,
) -> Result<(), String> {
    for (form, end, flags) in JS_BUILDS {
        let dir = out.join(form);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut cmd = cheby_command(cheby, cache, jobs, &["build", "--target", "js"]);
        cmd.args(flags)
            .arg("-o")
            .arg(dir.join(format!("{name}{end}")));
        let said = record_output(cmd, copy, None, &out.join(format!("{form}.out")))?;
        if said.starts_with("exit: Some(0)\n") {
            outcome.js = outcome.js.saturating_add(1);
        } else {
            outcome.fail(format!(
                "{name}: `cheby build --target js` ({form}) must build every example that \
                 runs on JavaScript (D-3274):\n{said}"
            ));
        }
    }
    Ok(())
}

/// Design T16: std's export record, which the release executable builds of
/// `name` wrote into the two caches, is in both and the same byte for
/// byte. The key comes from the first build's lookup log. `Ok` names the
/// record's size; `Err` says what is missing or differs.
fn compare_export_records(base: &Path, name: &str) -> Result<Result<String, String>, String> {
    let [(a, top_a, _), (_, top_b, _)] = BUILDS;
    let log = executable_cache_log(base, RELEASE, a, name);
    let text = std::fs::read_to_string(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let Some(key) = text
        .lines()
        .find_map(|l| l.strip_prefix("key export.std release "))
    else {
        return Ok(Err(
            "the release build looked up no std export record".to_owned()
        ));
    };
    let shard = key.get(..2).unwrap_or("00");
    let read = |top: &str| {
        let path = cache_dir(base, top, name)
            .join("v1/rec")
            .join(shard)
            .join(key);
        std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let (bytes_a, bytes_b) = match (read(top_a), read(top_b)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(e), _) | (_, Err(e)) => return Ok(Err(format!("std's export record: {e}"))),
    };
    if bytes_a != bytes_b {
        return Ok(Err(format!(
            "std's export records differ ({} and {} bytes)",
            bytes_a.len(),
            bytes_b.len()
        )));
    }
    Ok(Ok(format!(
        "std's export record identical ({} bytes)",
        bytes_a.len()
    )))
}

/// The generator's part (module documentation, 1): each shape generated
/// into two directories and compared; the projects of the first copies,
/// and the number of failures.
fn generate(base: &Path, lines: usize) -> Result<(Vec<(String, PathBuf)>, usize), String> {
    let mut failures: usize = 0;
    let mut projects: Vec<(String, PathBuf)> = Vec::new();
    for shape in Shape::ALL.into_iter().chain(Shape::HUGE_LITERALS) {
        let lines = if shape == Shape::Large {
            lines.max(40_000)
        } else if shape.is_huge_literal() {
            HUGE_ELEMENTS
        } else {
            lines
        };
        let config = Config {
            lines,
            shape,
            seed: 1,
        };
        let a = base.join("gen/a").join(shape.name());
        let b = base.join("gen/b/nested").join(shape.name());
        for dir in [&a, &b] {
            cheby_bench_gen::generate(&config)
                .write(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        match crate::compare_trees(&a, &b)? {
            None => println!("ok    generator `{}`: identical", shape.name()),
            Some(diff) => {
                failures = failures.saturating_add(1);
                println!("FAIL  generator `{}`: {diff}", shape.name());
            }
        }
        projects.push((format!("bench-{}", shape.name()), a));
    }
    Ok((projects, failures))
}

/// D-934: the two executables of `name`, a runnable example, byte for
/// byte. `Ok` says what was compared, naming the executable; `Err` gives
/// the first difference, or the failure of a build that did not succeed
/// twice, which no runnable example may have (D-1164).
fn compare_executables(
    base: &Path,
    profile: Profile,
    name: &str,
) -> Result<Result<String, String>, String> {
    let [(a, _, _), (b, _, _)] = BUILDS;
    let read_log = |label: &str| {
        let log = executable_log(base, profile, label, name);
        std::fs::read_to_string(&log).map_err(|e| format!("{}: {e}", log.display()))
    };
    let (log_a, log_b) = (read_log(a)?, read_log(b)?);
    if log_a != log_b {
        return Ok(Err(format!(
            "`cheby build` differs between the two builds:\n--- {a}\n{log_a}--- {b}\n{log_b}"
        )));
    }
    let (exe_a, exe_b) = (
        executable_path(base, profile, a, name),
        executable_path(base, profile, b, name),
    );
    if !log_a.starts_with("exit: Some(0)\n") {
        return Ok(Err(failed_build(&log_a)));
    }
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let (bytes_a, bytes_b) = (read(&exe_a)?, read(&exe_b)?);
    if bytes_a != bytes_b {
        let at = bytes_a
            .iter()
            .zip(&bytes_b)
            .position(|(x, y)| x != y)
            .unwrap_or_else(|| bytes_a.len().min(bytes_b.len()));
        return Ok(Err(format!(
            "executables `{}` and `{}` differ at byte {at} ({} and {} bytes)",
            exe_a.display(),
            exe_b.display(),
            bytes_a.len(),
            bytes_b.len()
        )));
    }
    let dsym = match compare_dsyms(&exe_a, &exe_b)? {
        Ok(true) => ", and their `.dSYM`s too",
        Ok(false) => "",
        Err(diff) => return Ok(Err(diff)),
    };
    let pdb = match compare_pdbs(&exe_a, &exe_b)? {
        Ok(true) => ", and their PDBs too",
        Ok(false) => "",
        Err(diff) => return Ok(Err(diff)),
    };
    Ok(Ok(format!(
        "executable `{}` identical to `{}` ({} bytes){dsym}{pdb}",
        exe_a.display(),
        exe_b.display(),
        bytes_a.len()
    )))
}

/// D-3213: the PDBs beside two executables, byte for byte. `Ok` says whether
/// there are any: every build on Windows writes one (D-3211), and no other
/// does. `Err` gives the difference.
fn compare_pdbs(exe_a: &Path, exe_b: &Path) -> Result<Result<bool, String>, String> {
    let pdb = |exe: &Path| {
        exe.with_file_name(cheby_link::pdb::file_name(
            exe.file_name().unwrap_or_default(),
        ))
    };
    let (a, b) = (pdb(exe_a), pdb(exe_b));
    if !a.exists() && !b.exists() {
        return Ok(if cfg!(windows) {
            Err(format!("`cheby build` wrote no `{}`", a.display()))
        } else {
            Ok(false)
        });
    }
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    Ok(if read(&a)? == read(&b)? {
        Ok(true)
    } else {
        Err(format!("`{}` differs from `{}`", a.display(), b.display()))
    })
}

/// D-2926: the `.dSYM` directories beside two executables, file by file
/// and byte for byte. `Ok` says whether there are any: every build on
/// macOS writes one (D-2920), and no other does. `Err` gives the first
/// difference.
fn compare_dsyms(exe_a: &Path, exe_b: &Path) -> Result<Result<bool, String>, String> {
    let bundle = |exe: &Path| {
        let mut name = exe.as_os_str().to_owned();
        name.push(".dSYM");
        PathBuf::from(name)
    };
    let (a, b) = (bundle(exe_a), bundle(exe_b));
    if !a.exists() && !b.exists() {
        return Ok(if cfg!(target_os = "macos") {
            Err(format!("`cheby build` wrote no `{}`", a.display()))
        } else {
            Ok(false)
        });
    }
    let (files_a, files_b) = (files_under(&a)?, files_under(&b)?);
    if files_a != files_b {
        return Ok(Err(format!(
            "`{}` and `{}` hold different files",
            a.display(),
            b.display()
        )));
    }
    for file in files_a {
        let read = |dir: &Path| {
            let path = dir.join(&file);
            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
        };
        if read(&a)? != read(&b)? {
            return Ok(Err(format!(
                "`{}` differs between `{}` and `{}`",
                file.display(),
                a.display(),
                b.display()
            )));
        }
    }
    Ok(Ok(true))
}

/// Whether `cheby build` must build `example` into an executable: every
/// runnable example, the ones whose `test.toml` has no `skip-run` (D-1164,
/// D-934). The rule reads `skip-run`, so an example joins the moment it
/// runs; the others are only checked.
fn must_build(example: &example::Example) -> bool {
    !example.config.skip_run
}

/// The failure of a `cheby build` of a runnable example that failed alike
/// twice, as `log` records it. Every such failure fails the check (D-1164,
/// D-934): a "not available yet" tool error (D-924) or a compile error as
/// much as a missing or stale runtime archive (D-929, D-930), no C
/// compiler, a failed link, an internal error or a signal.
fn failed_build(log: &str) -> String {
    let status = log.lines().next().unwrap_or("exit: (none)");
    let stderr = log.split_once("--- stderr\n").map_or("", |(_, e)| e);
    let first = stderr
        .lines()
        .find(|l| l.starts_with("error"))
        .unwrap_or("(no error line)");
    format!(
        "`cheby build` must build every runnable example (D-1164, D-934), but failed twice \
         alike ({status}): {first}"
    )
}

/// The cache of the build of `name` under `top`: a different absolute
/// path for each build, fresh since `base` is removed first.
fn cache_dir(base: &Path, top: &str, name: &str) -> PathBuf {
    base.join("cache").join(top).join(name)
}

fn jobs_args(jobs: Option<usize>) -> Vec<String> {
    jobs.map_or_default(|n| vec!["--jobs".to_owned(), n.to_string()])
}

/// Runs `cmd` in `dir` with `CHEBY_DUMP_DIR=dump` and writes its exit
/// status, its standard error and, with `stdout`, its standard output to
/// `log`.
fn record(
    mut cmd: Command,
    dir: &Path,
    dump: &Path,
    log: &Path,
    stdout: bool,
) -> Result<(), String> {
    let out = cmd
        .current_dir(dir)
        .env("CHEBY_DUMP_DIR", dump)
        .output()
        .map_err(|e| format!("cannot run {cmd:?}: {e}"))?;
    let text = format!(
        "exit: {:?}\n--- stdout\n{}--- stderr\n{}",
        out.status.code(),
        if stdout {
            String::from_utf8_lossy(&out.stdout)
        } else {
            "(not compared)\n".into()
        },
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(log, text).map_err(|e| format!("{}: {e}", log.display()))
}

/// Every file under `dir`, relative to it, sorted.
fn files_under(dir: &Path) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        if !dir.exists() {
            return Ok(());
        }
        let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out)?;
            } else {
                let relative = path
                    .strip_prefix(base)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                out.push(relative.to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

fn count_files(dir: &Path) -> Result<usize, String> {
    files_under(dir).map(|files| files.len())
}

/// Describes the first difference between two dump trees: a file only one
/// has, or the first line where a file differs.
fn compare_dumps(a: &Path, b: &Path) -> Result<Option<String>, String> {
    let (files_a, files_b) = (files_under(a)?, files_under(b)?);
    if let Some(only) = files_a.iter().find(|f| !files_b.contains(f)) {
        return Ok(Some(format!(
            "{} exists only with --jobs 1",
            only.display()
        )));
    }
    if let Some(only) = files_b.iter().find(|f| !files_a.contains(f)) {
        return Ok(Some(format!(
            "{} exists only with the default jobs",
            only.display()
        )));
    }
    for file in &files_a {
        let read = |dir: &Path| std::fs::read(dir.join(file)).map_err(|e| e.to_string());
        let (x, y) = (read(a)?, read(b)?);
        if x == y {
            continue;
        }
        let (x, y) = (String::from_utf8_lossy(&x), String::from_utf8_lossy(&y));
        let at = x
            .lines()
            .zip(y.lines())
            .position(|(l, r)| l != r)
            .unwrap_or_else(|| x.lines().count().min(y.lines().count()));
        let line = |text: &str| text.lines().nth(at).unwrap_or("<end>").to_owned();
        return Ok(Some(format!(
            "{} differs at line {}:\n        --jobs 1: {}\n        default:  {}",
            file.display(),
            at.saturating_add(1),
            line(&x),
            line(&y)
        )));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    use cheby_test_support::example::{Example, TestConfig};
    use cheby_test_support::milestone::Milestone;

    fn log(exit: &str, stderr: &str) -> String {
        format!("exit: {exit}\n--- stdout\n--- stderr\n{stderr}")
    }

    fn example(name: &str, skip_run: bool) -> Example {
        Example {
            name: name.to_owned(),
            dir: PathBuf::from(name),
            config: TestConfig {
                milestone: Milestone::M1,
                skip_run,
                reason: skip_run.then(|| "checked only".to_owned()),
                timing: false,
                native_only: None,
            },
        }
    }

    /// A scratch `base` of `check-determinism` for one test, removed first.
    fn scratch(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("xtask-determinism-{test}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        dir
    }

    /// `Contents` in the `.dSYM` beside the executable `exe`.
    fn dsym_contents(exe: &Path) -> PathBuf {
        let name = exe.file_name().unwrap().to_str().unwrap();
        exe.with_file_name(format!("{name}.dSYM")).join("Contents")
    }

    /// The PDB beside the executable `exe`.
    fn pdb(exe: &Path) -> PathBuf {
        exe.with_file_name(cheby_link::pdb::file_name(exe.file_name().unwrap()))
    }

    /// Writes the two builds of `name` under `base` as `build_executable`
    /// records them: each label's log and, if given, its executable with a
    /// `.dSYM`, as on macOS, and a PDB, as on Windows.
    fn builds(base: &Path, name: &str, logs: [&str; 2], exes: Option<[&[u8]; 2]>) {
        let [(a, _, _), (b, _, _)] = BUILDS;
        let [debug, ..] = PROFILES;
        for (i, label) in [a, b].into_iter().enumerate() {
            let exe = executable_path(base, debug, label, name);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(executable_log(base, debug, label, name), logs[i]).unwrap();
            if let Some(bytes) = exes {
                std::fs::write(&exe, bytes[i]).unwrap();
                let contents = dsym_contents(&exe);
                std::fs::create_dir_all(&contents).unwrap();
                std::fs::write(contents.join("Info.plist"), "plist").unwrap();
                std::fs::write(pdb(&exe), "pdb").unwrap();
            }
        }
    }

    /// Module documentation item 4, the logged rule (D-1164, D-934): every
    /// runnable example (no `skip-run`) must build, so no refusal is
    /// accepted for one, neither a "not available yet" tool error (D-924)
    /// nor a compile error, which D-1114 accepted before the rule covered
    /// every runnable example; any other failure fails as before, and two
    /// identical executables pass. An example with `skip-run` is not built.
    /// The test keeps the name it had under D-1114's accepted refusals, the
    /// rule it pinned before D-1164 reached every runnable example.
    #[test]
    fn refusals_allowed_only_for_not_yet_and_compile_errors() {
        assert!(must_build(&example("001_hello_world", false)));
        assert!(must_build(&example("020_ffi_handle", false)));
        // A synthetic check-only example, named after no example of
        // `docs/examples/` (the log's wave-9 Open list): it once borrowed
        // 031's name, and the real 031 runs since D-1273.
        assert!(!must_build(&example("999_synthetic_check_only", true)));

        let base = scratch("refusals");
        let not_yet = log(
            "Some(1)",
            "error: `cheby build --target native` is not available yet on Windows (planned for \
             M6)\n",
        );
        let compile = log(
            "Some(1)",
            "error[E0053]: no symbol\n --> src/main.cheby:1:1\n",
        );
        let mut refused = vec![not_yet, compile];
        for stderr in [
            "error: the runtime archive `/nonexistent/libcheby_rt_exe.a` does not exist\n",
            "error: the runtime archive `x` was built from another runtime\n",
            "error: internal compiler error: something\n",
            "error: the link failed\n",
            "",
        ] {
            refused.push(log("Some(1)", stderr));
        }
        refused.push(log("None", "error[E0053]: x\n"));
        refused.push(log("Some(101)", "error[E0053]: x\n"));
        for (i, failed) in refused.iter().enumerate() {
            let name = format!("{i:03}_example");
            builds(&base, &name, [failed, failed], None);
            let diff = compare_executables(&base, PROFILES[0], &name)
                .unwrap()
                .unwrap_err();
            assert!(
                diff.contains("must build every runnable example (D-1164, D-934)"),
                "{diff}"
            );
        }

        let ok = log("Some(0)", "");
        builds(&base, "100_same", [&ok, &ok], Some([b"exe", b"exe"]));
        let same = compare_executables(&base, PROFILES[0], "100_same")
            .unwrap()
            .unwrap();
        assert!(same.contains("identical"), "{same}");
        builds(&base, "101_other", [&ok, &ok], Some([b"exe", b"exf"]));
        let other = compare_executables(&base, PROFILES[0], "101_other")
            .unwrap()
            .unwrap_err();
        assert!(other.contains("differ at byte 2"), "{other}");
        // D-2926: the `.dSYM`s are compared as the executables are.
        assert!(same.contains("`.dSYM`s too"), "{same}");
        // D-3213: and so are the PDBs.
        assert!(same.contains("PDBs too"), "{same}");
        let [(a, _, _), _] = BUILDS;
        let exe = executable_path(&base, PROFILES[0], a, "100_same");
        std::fs::write(dsym_contents(&exe).join("Info.plist"), "other").unwrap();
        let dsym = compare_executables(&base, PROFILES[0], "100_same")
            .unwrap()
            .unwrap_err();
        assert!(dsym.contains("Info.plist` differs"), "{dsym}");
        std::fs::write(dsym_contents(&exe).join("extra"), "").unwrap();
        let dsym = compare_executables(&base, PROFILES[0], "100_same")
            .unwrap()
            .unwrap_err();
        assert!(dsym.contains("hold different files"), "{dsym}");
        builds(
            &base,
            "102_one_failed",
            [&ok, &refused[0]],
            Some([b"exe", b"exe"]),
        );
        let one = compare_executables(&base, PROFILES[0], "102_one_failed")
            .unwrap()
            .unwrap_err();
        assert!(one.contains("differs between the two builds"), "{one}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Module documentation item 4 (design T16): std's export record that
    /// the first release build's log names must be in both caches, the same
    /// byte for byte; a log without its key, a missing record or two
    /// different records fail.
    #[test]
    fn determinism_export_records_compare() {
        let base = scratch("exports");
        let [(a, top_a, _), (_, top_b, _)] = BUILDS;
        let key = "c901199209f782e80165fe5e1a48d047";
        let record = |name: &str, top: &str, bytes: &[u8]| {
            let path = cache_dir(&base, top, name).join("v1/rec/c9").join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let log = |name: &str, text: &str| {
            let path = executable_cache_log(&base, RELEASE, a, name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let line = format!("export.std release hit\nkey export.std release {key}\n");
        log("same", &line);
        record("same", top_a, b"rec");
        record("same", top_b, b"rec");
        let same = compare_export_records(&base, "same").unwrap().unwrap();
        assert!(same.contains("identical (3 bytes)"), "{same}");
        log("other", &line);
        record("other", top_a, b"rec");
        record("other", top_b, b"red");
        let other = compare_export_records(&base, "other").unwrap().unwrap_err();
        assert!(other.contains("differ"), "{other}");
        log("missing", &line);
        record("missing", top_a, b"rec");
        let missing = compare_export_records(&base, "missing")
            .unwrap()
            .unwrap_err();
        assert!(missing.contains("std's export record"), "{missing}");
        log("unread", "code.std std::io hit\n");
        let unread = compare_export_records(&base, "unread")
            .unwrap()
            .unwrap_err();
        assert!(
            unread.contains("looked up no std export record"),
            "{unread}"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Module documentation item 6 (D-1283): a warm command
    /// equals the cold build when its record is the cold one's text and
    /// no constant lookup missed; another output line or a constant
    /// evaluated again is a difference, and a command that looked nothing
    /// up (no log) is none.
    #[test]
    fn determinism_warm_compares_outputs_and_constants() {
        let base = scratch("warm");
        std::fs::create_dir_all(&base).unwrap();
        let cold = base.join("run.out");
        let text = log("Some(0)", "warning[W0002]: x\n");
        std::fs::write(&cold, &text).unwrap();
        let lookups = base.join("run.log");
        std::fs::write(&lookups, "code.run app hit\nconst app::limit hit\n").unwrap();
        assert_eq!(
            warm_difference("run", &cold, &text, &lookups).unwrap(),
            None
        );
        assert_eq!(
            warm_difference("run", &cold, &text, &base.join("none.log")).unwrap(),
            None
        );

        let other = log("Some(1)", "warning[W0002]: x\n");
        let diff = warm_difference("run", &cold, &other, &lookups)
            .unwrap()
            .unwrap();
        assert!(diff.contains("`cheby run` differs at line 1"), "{diff}");

        std::fs::write(&lookups, "const app::limit miss\nconst app::other hit\n").unwrap();
        let diff = warm_difference("run", &cold, &text, &lookups)
            .unwrap()
            .unwrap();
        assert!(
            diff.contains("evaluated constants again: const app::limit miss"),
            "{diff}"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Module documentation item 3: the commands that write into each
    /// build's cache, in the summary line's order.
    #[test]
    fn determinism_warm_cache_lines_name_the_commands() {
        let mut project = Project::shape("bench-small".to_owned(), PathBuf::from("x"));
        assert_eq!(project.commands(), ["check"]);
        project.tests = true;
        assert_eq!(project.commands(), ["check", "test"]);
        project.run = Some(Run {
            stdin: None,
            args: example::RunArgs::default(),
            js: true,
        });
        assert_eq!(
            project.commands(),
            [
                "check",
                "build",
                "build --release",
                "build --debug-info",
                "run",
                "test"
            ]
        );
    }

    /// Module documentation item 5: an example is built for `js` unless it is
    /// native only or never run, and a module that differs is found among the
    /// files of its two builds.
    // @decisions: D-3274
    #[test]
    fn determinism_compares_javascript() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut hello = example::all(root).unwrap().remove(0);
        let js = |ex: &Example| Project::of_example(ex).unwrap().run.map(|run| run.js);
        assert_eq!(js(&hello), Some(true));
        hello.config.native_only = Some("a reason".to_owned());
        assert_eq!(js(&hello), Some(false));
        hello.config.skip_run = true;
        assert_eq!(js(&hello), None);

        let base = scratch("js");
        let [a, b] = ["a", "b"].map(|label| base.join(label));
        for (dir, text) in [(&a, "let x = 1;\n"), (&b, "let y = 1;\n")] {
            let modules = dir.join("js").join("app");
            std::fs::create_dir_all(&modules).unwrap();
            std::fs::write(modules.join("main.mjs"), text).unwrap();
        }
        let diff = compare_dumps(&a, &b).unwrap().unwrap();
        assert!(diff.contains("main.mjs differs at line 1"), "{diff}");
        assert_eq!(compare_dumps(&a, &a).unwrap(), None);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
