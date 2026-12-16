//! `cargo xtask sanitize <address|thread|miri>`: the sanitizer jobs of
//! `nightly.yml` and the jobs of `miri.yml` (D-721, D-1322), one driver for
//! the workflows and for the local runs that stand as their evidence before
//! the push (D-862; D-882).
//!
//! Every step is a `cargo` command on the pinned nightly [`NIGHTLY`] (D-781).
//! The driver edits no file, and it builds into its own target directory:
//! `--target-dir`, by default `target/sanitize-<s>` (the workflow's); local
//! runs pass a scratch directory.
//!
//! - **address** and **thread**: `cargo +<nightly> nextest run --locked
//!   -Zbuild-std --target <host>` with `RUSTFLAGS` and `RUSTDOCFLAGS`
//!   `-Zsanitizer=<s> --cfg cheby_sanitize="<s>"`. `-Zbuild-std` is
//!   required by the thread sanitizer and keeps std instrumented like the rest;
//!   `--target` keeps the flags away from build scripts and proc macros.
//!   Every step sets `CHEBY_RT_TEST_EMULATED=1` (the runtime's tests keep
//!   their checks but assert no upper time bound) and `CHEBY_HARNESS_SCALE=10`
//!   (the harnesses' timeouts, D-748), and runs its tests one at a time,
//!   `-j 1` (D-725). The `loom` models are skipped, since loom switches
//!   stacks on its own (D-863). The steps are `STEPS`. Each test command
//!   gets one fresh `CHEBY_TEST_KEEP_CACHE` and `CHEBY_TEST_VERDICTS`, as
//!   `cargo xtask test` gives a run (D-1554, D-1556), so the harness trials
//!   of a step share one cache, as when the harness was one process, and
//!   the step prints the pending summary.
//! - **miri**: `cargo +<nightly> miri nextest run --locked -p cheby_runtime
//!   --lib` over the subset of [`MIRI_GROUPS`], one step per group
//!   (D-884), with [`MIRIFLAGS`] and `PROPTEST_CASES=4`. Each group runs
//!   `-j 1`, so Miri interprets one test at a time on one core, and
//!   `--jobs <n>` runs n groups at once. nextest starts one Miri process
//!   per test (D-1553). `--shard <k>/<n>` runs the groups of shard k of
//!   [`MIRI_SHARDS`], as one job of `miri.yml`'s matrix does (D-1663).
//!
//! The harness steps (`ui-deadlock`, `ui-property`, `conformance`, `aot`,
//! `repl`) and the poison-off pass leave `CHEBY_MILESTONE`, `CHEBY_PENDING` and
//! `CHEBY_PENDING_ALLOW` as the caller set them: local evidence for a
//! milestone's exit names the next milestone with `CHEBY_PENDING=require`,
//! so a failing trial of the one that ends fails the step, and the
//! workflow needs neither once `tests/milestone` names the next. Every other variable that selects a mode of `cheby` or of a
//! test (`CHEBY_THREADS`, `CHEBY_RT_STRESS_MIGRATE`, `CHEBY_RC`,
//! `CHEBY_RT_POISON`, `CHEBY_UNWIND_EDGES`, `CHEBY_BLESS`) is removed, and
//! a step sets only what it names, so a step always runs what `--list`
//! says.
//!
//! The sanitizers' options: `ASAN_OPTIONS` has `abort_on_error=1`,
//! `detect_stack_use_after_return=1` and `allocator_may_return_null=1`
//! (the out-of-memory tests expect a null, D-642); `TSAN_OPTIONS` has
//! `halt_on_error=1`, `second_deadlock_stack=1`,
//! `allocator_may_return_null=1` and
//! `suppressions=.github/tsan-suppressions.txt`, which lists reports from
//! dependencies only, each with its reason (D-863). On Linux, the leak
//! checker is on for the `jit`, `ui-deadlock`, `ui-property`, `conformance`,
//! `aot` and `examples-poison-off` steps. A constant's objects are static (D-539),
//! held only by the constant's slot `cb$const$…`, which an executable keeps
//! in its own data, which the checker scans (D-1337), and the JIT in its
//! data memory, which it does not; so the runtime tells the checker about
//! every object that becomes static (D-1637). It is off for
//! `runtime` and `runtime-stress`, whose unit tests leak on purpose (leaked
//! fixtures, child processes that end at a halt or a refusal without
//! cleanup), and for `repl`, since the REPL never frees what its entries
//! return, its session values (D-547, no leak check in the REPL: D-458);
//! the runtime's own leak check (status 102, D-458) stays on everywhere
//! (D-881). Fiber stack
//! slots are registered as root regions under the address cfg, so objects
//! held by fibers a halt freezes are not reported (D-708, D-859). The leak
//! checker does not run on macOS, so
//! `detect_leaks` is not passed there. A caller's `ASAN_OPTIONS`, `TSAN_OPTIONS`
//! and `MIRIFLAGS` come after the driver's and win.
//!
//! Each step prints one summary line, `sanitize <s> <step>: ...`, with its
//! status, its build and test times, the sanitizer reports found in its
//! output, and the summary lines of the test runs (nextest's `Summary`
//! line and the pending summary's `pending ...` lines). A report fails a step even if
//! the command exited 0. The last line sums the steps up. `--list` prints
//! the steps without running anything; `--no-run` only builds what they
//! need (a local `-Zbuild-std` build takes a lock its test run does not);
//! `--log-dir` keeps each step's output in a file as it comes;
//! `--build-cheby <path>` runs no step and copies the sanitized `cheby`
//! there, for `rc_differential`'s `address` leg (D-1338).
//!
//! The `aot` step builds the sanitized archive first, since nextest
//! does not, and `cheby build` looks for it next to the sanitized `cheby`
//! (D-929). The sanitized `cheby` adds the sanitizer's runtime to the link
//! line (`cheby_link::link::SANITIZER_RUNTIME`, D-1337).

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{FreshDir, HarnessCache, KEEP_CACHE_ENV};
use cheby_test_support::milestone::{Expectation, Setting, VERDICTS_ENV, Verdicts, merged_summary};
use cheby_test_support::{example, golden, process, threads};

/// The dated nightly of `nightly.yml` and `miri.yml` (D-781, D-721).
pub(crate) const NIGHTLY: &str = "nightly-2026-11-17";

/// `CHEBY_HARNESS_SCALE` of every sanitizer step (D-748, D-725).
const HARNESS_SCALE: u32 = 10;

/// Miri's flags: permissive provenance, since the runtime turns words into
/// pointers with `with_exposed_provenance` throughout (`object.rs`);
/// isolation off, since proptest looks up its regression files with
/// `getcwd`; and Miri's leak check off, since Cheby objects hold each
/// other as integer words, which Miri cannot follow, so every object a
/// test makes immortal on purpose (a forgotten word, a count that
/// overflowed to static, D-454) would be reported. The runtime's own
/// accounting checks leaks instead: each test's domain returns to where it
/// started (D-884).
pub(crate) const MIRIFLAGS: &str =
    "-Zmiri-permissive-provenance -Zmiri-disable-isolation -Zmiri-ignore-leaks";

/// Proptest's cases per property under Miri, which interprets every case.
const PROPTEST_CASES: &str = "4";

/// Variables that select a mode of `cheby` or of a test. The driver
/// removes them, so a step runs exactly what it names.
const MODE_VARIABLES: [&str; 6] = [
    "CHEBY_THREADS",
    "CHEBY_RT_STRESS_MIGRATE",
    "CHEBY_RC",
    "CHEBY_RT_POISON",
    "CHEBY_UNWIND_EDGES",
    "CHEBY_BLESS",
];

/// Variables of the caller's cargo setup that would change the build: the
/// driver passes its flags, target directory and toolchain explicitly.
const BUILD_VARIABLES: [&str; 7] = [
    "RUSTUP_TOOLCHAIN",
    "RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_ENCODED_RUSTDOCFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "CARGO_TARGET_DIR",
];

/// Which job runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Sanitizer {
    /// The address sanitizer, with the leak checker on Linux.
    Address,
    /// The thread sanitizer.
    Thread,
    /// The Miri subset of the runtime.
    Miri,
}

impl Sanitizer {
    /// The name `-Zsanitizer` and `cheby_sanitize` take.
    #[must_use]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Thread => "thread",
            Self::Miri => "miri",
        }
    }
}

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// address, thread or miri
    #[arg(value_enum)]
    sanitizer: Sanitizer,
    /// Run only this step; repeat it for several (see `--list`)
    #[arg(long = "step", value_name = "NAME")]
    steps: Vec<String>,
    /// Print the steps and their commands without running them
    #[arg(long)]
    list: bool,
    /// The target directory (default: `target/sanitize-<sanitizer>`); local
    /// runs pass a scratch directory, never the main `target/`
    #[arg(long, value_name = "DIR")]
    target_dir: Option<PathBuf>,
    /// Miri only: how many groups run at once
    #[arg(long, default_value_t = NonZeroUsize::MIN)]
    jobs: NonZeroUsize,
    /// Miri only: run the groups of shard K of N, as one job of `miri.yml`'s
    /// matrix does; N must be the table's shard count
    #[arg(long, value_name = "K/N", value_parser = parse_shard, conflicts_with = "steps")]
    shard: Option<u8>,
    /// Also write each step's output, as it comes, to
    /// `<DIR>/<sanitizer>-<step>.log` (created if missing)
    #[arg(long, value_name = "DIR")]
    log_dir: Option<PathBuf>,
    /// Only build what the steps need, and run no test (so a build can
    /// take a lock that the test run does not need)
    #[arg(long)]
    no_run: bool,
    /// Run no step: build the sanitized `cheby` and copy it to this path,
    /// as `rc_differential`'s `address` leg does (D-1338)
    #[arg(long, value_name = "PATH", conflicts_with_all = ["steps", "list", "no_run"])]
    build_cheby: Option<PathBuf>,
}

/// One test group of the Miri subset: a filter over the runtime's
/// unit tests and the tests it skips, each with its reason.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MiriGroup {
    /// The step is `miri-<name>`.
    pub name: &'static str,
    /// The job of `miri.yml`'s matrix that runs the group, 1 to
    /// [`MIRI_SHARDS`] (D-1663).
    pub shard: u8,
    /// A substring of the test path (`test(~…)` in nextest's filterset).
    pub filter: &'static str,
    /// Substrings of the tests left out (`not test(~…)`, as libtest's
    /// `--skip`), with their reasons.
    pub skips: &'static [(&'static str, &'static str)],
}

/// How many jobs `miri.yml`'s matrix runs the Miri groups in (D-1663).
pub(crate) const MIRI_SHARDS: u8 = 4;

/// Parses `--shard K/N` into K, from 1. N must be [`MIRI_SHARDS`], so a
/// workflow and the table cannot disagree on the count.
fn parse_shard(text: &str) -> Result<u8, String> {
    let (index, count) = text
        .split_once('/')
        .ok_or_else(|| format!("`{text}` is not K/N"))?;
    let number = |part: &str| {
        part.parse::<u8>()
            .map_err(|_| format!("`{text}` is not K/N"))
    };
    let (index, count) = (number(index)?, number(count)?);
    if count != MIRI_SHARDS {
        return Err(format!(
            "the Miri groups are in {MIRI_SHARDS} shards, not {count}"
        ));
    }
    if index == 0 || index > count {
        return Err(format!("shard {index} is not one of 1 to {count}"));
    }
    Ok(index)
}

/// The steps of the Miri groups in `shard`, in the plan's order.
fn in_shard(planned: Vec<Planned>, shard: u8) -> Vec<Planned> {
    planned
        .into_iter()
        .filter(|step| {
            MIRI_GROUPS
                .iter()
                .any(|g| g.shard == shard && step.name == format!("miri-{}", g.name))
        })
        .collect()
}

/// The Miri subset (D-884): the runtime's pure modules, the
/// frame-walk tests (`locate_tests`), the backtrace tests and the timer
/// tests written for Miri (D-1322). The scheduler, the pool, io, entries
/// and the `loom` models stay out: they switch stacks, start threads that
/// park or call the poller, which Miri cannot run. A test is skipped only
/// for its size; a test too slow under Miri at its normal size gets a
/// `cfg!(miri)` size in its own file where it can. `miri.yml` runs the
/// groups in [`MIRI_SHARDS`] jobs side by side, each with a limit of its
/// own (D-1663): `num`, the slowest, alone, then `hamt` alone, then `alloc`
/// and `list`, then the rest. In each job, `--jobs 4` runs four groups at
/// once, and the slowest groups of a shard come first, so the job ends
/// early.
pub(crate) const MIRI_GROUPS: &[MiriGroup] = &[
    MiriGroup {
        name: "hamt",
        shard: 2,
        filter: "hamt::",
        skips: &[],
    },
    MiriGroup {
        name: "num",
        shard: 1,
        filter: "num::",
        skips: &[
            (
                "num::math::reference::tests::exact_midpoints_of_pow_round_to_even",
                "size: one 256-bit pow by series, about 30 minutes under Miri; \
                 the stable and sanitizer builds run it",
            ),
            (
                "num::math::accurate::tests::constants_have_their_known_bits",
                "size: pi and ln 2 by series to 256 bits, about 6 minutes under Miri; \
                 the stable and sanitizer builds run it",
            ),
        ],
    },
    MiriGroup {
        name: "alloc",
        shard: 3,
        filter: "alloc::",
        skips: &[
            (
                "alloc::domain_tests::four_threads_count_exactly_in_one_domain",
                "size: 40,000 allocations on four threads, over 30 minutes under Miri; \
                 the stable and sanitizer builds run it",
            ),
            (
                "alloc::domain_tests::more_threads_than_shards_count_exactly",
                "size: 3,000 allocations on each of more threads than shards; \
                 the stable and sanitizer builds run it",
            ),
            (
                "alloc::domain_tests::a_producer_and_a_consumer_rarely_sum_the_shards",
                "size: 100,000 allocations handed between two threads, about 10 minutes \
                 under Miri; the stable and sanitizer builds run it",
            ),
            (
                "alloc::tests::custom_kinds_free_through_the_worklist",
                "size: a million-deep chain; the stable and sanitizer builds run it",
            ),
            (
                "alloc::tests::freezing_makes_deep_and_shared_values_static",
                "size: a million-deep value; the stable and sanitizer builds run it",
            ),
            (
                "alloc::trim::tests::only_a_large_free_calls_the_collect",
                "size: two chains of 262,144 tuples, the 4 MiB of one free (D-2145), \
                 over five hours under Miri; the stable and sanitizer builds run it",
            ),
            (
                "alloc::out_of_memory_tests::",
                "size: they ask the allocator for impossible sizes and expect its null \
                 (D-642), which Miri reports as resource exhaustion instead; the stable \
                 and sanitizer builds run them (allocator_may_return_null=1)",
            ),
        ],
    },
    MiriGroup {
        name: "list",
        shard: 3,
        filter: "list::",
        skips: &[],
    },
    MiriGroup {
        name: "generic",
        shard: 4,
        filter: "generic::",
        skips: &[],
    },
    MiriGroup {
        name: "text",
        shard: 4,
        filter: "text::",
        skips: &[("num::text::", "in the `num` group")],
    },
    MiriGroup {
        name: "bytes",
        shard: 4,
        filter: "bytes::",
        skips: &[],
    },
    MiriGroup {
        name: "locate",
        shard: 4,
        filter: "locate_tests::",
        skips: &[],
    },
    // D-1039, D-1042: the backtrace's walks on synthetic stacks (N7b).
    MiriGroup {
        name: "backtrace",
        shard: 4,
        filter: "backtrace_tests::",
        skips: &[],
    },
    MiriGroup {
        name: "rc",
        shard: 4,
        filter: "rc::",
        skips: &[],
    },
    MiriGroup {
        name: "layout",
        shard: 4,
        filter: "layout::",
        skips: &[],
    },
    MiriGroup {
        name: "string",
        shard: 4,
        filter: "string::",
        skips: &[],
    },
    MiriGroup {
        name: "abi",
        shard: 4,
        filter: "abi::",
        skips: &[],
    },
    MiriGroup {
        name: "values",
        shard: 4,
        filter: "values::",
        skips: &[],
    },
    MiriGroup {
        name: "timer",
        shard: 4,
        filter: "sched::timer::tests::miri_timer_",
        skips: &[],
    },
];

/// Whether the leak checker runs in a step (D-881).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaks {
    /// `detect_leaks=1` on Linux.
    On,
    /// `detect_leaks=0`: the runtime's unit tests leak on purpose, and the
    /// REPL never frees its session values (D-547, D-458).
    Off,
}

/// What one command of a step does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// `cargo nextest run` with these arguments (package and test
    /// selection, `-j` and a filterset) and environment.
    Test {
        env: Vec<(&'static str, &'static str)>,
        args: Vec<&'static str>,
    },
    /// Builds the sanitized runtime archive next to the sanitized `cheby`,
    /// where `cheby build` looks for it (D-929, D-1337): nextest does not
    /// build it.
    Archive,
    /// Builds the sanitized `cheby` and runs every example's run trial with
    /// `CHEBY_RT_POISON=0`, comparing with the goldens (D-844): the
    /// harnesses poison freed objects in every trial, so only this pass
    /// executes the block cache and the inline reuse paths.
    ExamplesPoisonOff,
}

/// One step of an address or thread job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub name: &'static str,
    /// Whether the step runs under each sanitizer.
    pub address: bool,
    pub thread: bool,
    pub leaks: Leaks,
    pub actions: Vec<Action>,
}

/// Examples that run under the address sanitizer only, because they fail
/// under the thread sanitizer only when their own timeouts expire under its
/// slowdown
/// (D-863, D-725). Empty until a run shows one; the workflow's header names
/// each.
pub(crate) const THREAD_TIMING_SKIPS: &[&str] = &[];

/// The steps of the address and thread jobs (plan §2.3), in order.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "the table of steps reads best as one list"
)]
pub(crate) fn steps() -> Vec<Step> {
    let runtime_args = vec![
        "-p",
        "cheby_runtime",
        "--lib",
        "-j",
        "1",
        "-E",
        "not test(~models::)",
    ];
    let ui_deadlock_args = vec![
        "-p",
        "cheby_cli",
        "--test",
        "ui",
        "-j",
        "1",
        "-E",
        "test(~10-concurrency/deadlock/) & not test(~@js)",
    ];
    // The UI tests of properties, whose cases take turns on the M:N
    // scheduler (D-2041), at two thread counts under migration stress.
    let ui_property_args = vec![
        "-p",
        "cheby_cli",
        "--test",
        "ui",
        "-j",
        "1",
        "-E",
        "(test(~13-tooling/property/) | test(~10-concurrency/property/)) & not test(~@js)",
    ];
    vec![
        Step {
            name: "runtime",
            address: true,
            thread: true,
            leaks: Leaks::Off,
            actions: vec![Action::Test {
                env: vec![],
                args: runtime_args.clone(),
            }],
        },
        Step {
            name: "runtime-stress",
            address: true,
            thread: true,
            leaks: Leaks::Off,
            actions: vec![Action::Test {
                env: vec![("CHEBY_RT_STRESS_MIGRATE", "1")],
                args: runtime_args,
            }],
        },
        Step {
            name: "jit",
            address: true,
            thread: true,
            leaks: Leaks::On,
            actions: vec![Action::Test {
                env: vec![],
                args: vec!["-p", "cheby_jit", "-j", "1"],
            }],
        },
        Step {
            name: "ui-deadlock",
            address: true,
            thread: true,
            leaks: Leaks::On,
            actions: vec![
                Action::Test {
                    env: vec![("CHEBY_THREADS", "4"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                    args: ui_deadlock_args.clone(),
                },
                Action::Test {
                    env: vec![("CHEBY_THREADS", "2"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                    args: ui_deadlock_args,
                },
            ],
        },
        Step {
            name: "ui-property",
            address: true,
            thread: true,
            leaks: Leaks::On,
            actions: vec![
                Action::Test {
                    env: vec![("CHEBY_THREADS", "4"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                    args: ui_property_args.clone(),
                },
                Action::Test {
                    env: vec![("CHEBY_THREADS", "2"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                    args: ui_property_args,
                },
            ],
        },
        Step {
            name: "conformance",
            address: true,
            thread: true,
            leaks: Leaks::On,
            actions: vec![Action::Test {
                env: vec![("CHEBY_THREADS", "4"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                // The 2- and 4-thread variants of every run and `::test`
                // trial (testing.md).
                args: vec![
                    "-p",
                    "cheby_cli",
                    "--test",
                    "conformance",
                    "-j",
                    "1",
                    "-E",
                    "test(~@threads=) & not test(~@threads=1)",
                ],
            }],
        },
        Step {
            name: "aot",
            address: true,
            thread: true,
            leaks: Leaks::On,
            // The `@aot` trial of every example that runs: `cheby build`,
            // then the executable at every thread variant (D-1025, D-1337).
            actions: vec![
                Action::Archive,
                Action::Test {
                    env: vec![("CHEBY_THREADS", "4"), ("CHEBY_RT_STRESS_MIGRATE", "1")],
                    args: vec![
                        "-p",
                        "cheby_cli",
                        "--test",
                        "conformance",
                        "-j",
                        "1",
                        "-E",
                        "test(~@aot)",
                    ],
                },
            ],
        },
        Step {
            name: "examples-poison-off",
            address: true,
            thread: false,
            leaks: Leaks::On,
            actions: vec![Action::ExamplesPoisonOff],
        },
        Step {
            name: "repl",
            address: true,
            thread: true,
            leaks: Leaks::Off,
            actions: vec![Action::Test {
                env: vec![],
                args: vec!["-p", "cheby_cli", "--test", "repl", "-j", "1"],
            }],
        },
    ]
}

/// What `--list` and a run show for one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Planned {
    /// `runtime`, `miri-hamt`, ...
    pub name: String,
    /// One line per command.
    pub commands: Vec<String>,
}

/// The steps of `sanitizer`, in order.
#[must_use]
pub(crate) fn plan(sanitizer: Sanitizer) -> Vec<Planned> {
    match sanitizer {
        Sanitizer::Miri => MIRI_GROUPS
            .iter()
            .map(|group| Planned {
                name: format!("miri-{}", group.name),
                commands: vec![describe_miri(group)],
            })
            .collect(),
        Sanitizer::Address | Sanitizer::Thread => steps()
            .into_iter()
            .filter(|step| runs_under(step, sanitizer))
            .map(|step| Planned {
                name: step.name.to_owned(),
                commands: step
                    .actions
                    .iter()
                    .map(|action| describe_action(action, sanitizer))
                    .collect(),
            })
            .collect(),
    }
}

fn runs_under(step: &Step, sanitizer: Sanitizer) -> bool {
    match sanitizer {
        Sanitizer::Address => step.address,
        Sanitizer::Thread => step.thread,
        Sanitizer::Miri => false,
    }
}

fn describe_miri(group: &MiriGroup) -> String {
    let mut line = format!(
        "cargo miri nextest run -p cheby_runtime --lib -j 1 -E '{}'",
        miri_filterset(group)
    );
    for (skip, reason) in group.skips {
        let _ = write!(line, " (skips {skip}: {reason})");
    }
    line
}

/// The filterset of a Miri group: its tests, without its skips.
fn miri_filterset(group: &MiriGroup) -> String {
    let mut filter = format!("test(~{})", group.filter);
    for (skip, _) in group.skips {
        let _ = write!(filter, " & not test(~{skip})");
    }
    filter
}

fn describe_action(action: &Action, sanitizer: Sanitizer) -> String {
    match action {
        Action::Test { env, args } => {
            let mut words: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            words.push("cargo nextest run".to_owned());
            // Quoted where a shell would read a character of the argument,
            // such as a filterset's parentheses, so a line can be pasted.
            words.extend(test_args(args, sanitizer).into_iter().map(|arg| {
                if arg.contains([' ', '(', ')', '&', '|', '!', ';', '*', '$']) {
                    format!("'{arg}'")
                } else {
                    arg
                }
            }));
            words.join(" ")
        }
        Action::Archive => "cargo build -p cheby_rt_exe".to_owned(),
        Action::ExamplesPoisonOff => {
            "cargo build -p cheby_cli --bin cheby, then `cheby run` of every example with \
             CHEBY_RT_POISON=0 against its goldens"
                .to_owned()
        }
    }
}

/// `args`, with the skips of [`THREAD_TIMING_SKIPS`] added to the
/// conformance step's filterset under the thread sanitizer. nextest takes
/// the union of several `-E`, so the skips join the step's own filterset.
fn test_args(args: &[&'static str], sanitizer: Sanitizer) -> Vec<String> {
    let mut out: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    if sanitizer == Sanitizer::Thread
        && args.contains(&"conformance")
        && !THREAD_TIMING_SKIPS.is_empty()
    {
        let skips = THREAD_TIMING_SKIPS
            .iter()
            .map(|example| format!("not test(~{example})"))
            .collect::<Vec<_>>()
            .join(" & ");
        match out.iter().position(|a| a == "-E") {
            Some(at) => {
                if let Some(filter) = out.get_mut(at.saturating_add(1)) {
                    *filter = format!("({filter}) & {skips}");
                }
            }
            None => out.extend(["-E".to_owned(), skips]),
        }
    }
    out
}

/// The steps `names` selects from `planned`, in the plan's order; all of
/// them when `names` is empty.
///
/// # Errors
///
/// Returns a message naming an unknown step.
pub(crate) fn select(planned: Vec<Planned>, names: &[String]) -> Result<Vec<Planned>, String> {
    if let Some(unknown) = names
        .iter()
        .find(|name| !planned.iter().any(|step| step.name == **name))
    {
        let known: Vec<_> = planned.iter().map(|step| step.name.as_str()).collect();
        return Err(format!(
            "no step `{unknown}`; the steps are: {}",
            known.join(", ")
        ));
    }
    Ok(planned
        .into_iter()
        .filter(|step| names.is_empty() || names.contains(&step.name))
        .collect())
}

/// `ASAN_OPTIONS` or `TSAN_OPTIONS` of a step; `None` for Miri.
#[must_use]
pub(crate) fn sanitizer_options(
    sanitizer: Sanitizer,
    leaks: Leaks,
    linux: bool,
    suppressions: &Path,
) -> Option<(&'static str, String)> {
    match sanitizer {
        Sanitizer::Address => {
            let mut options = "abort_on_error=1:detect_stack_use_after_return=1:\
                               allocator_may_return_null=1"
                .to_owned();
            if linux {
                options.push_str(match leaks {
                    Leaks::On => ":detect_leaks=1",
                    Leaks::Off => ":detect_leaks=0",
                });
            }
            Some(("ASAN_OPTIONS", options))
        }
        Sanitizer::Thread => Some((
            "TSAN_OPTIONS",
            format!(
                "halt_on_error=1:second_deadlock_stack=1:allocator_may_return_null=1:\
                 suppressions={}",
                suppressions.display()
            ),
        )),
        Sanitizer::Miri => None,
    }
}

/// `ours`, then the caller's `value` of the same variable, which wins
/// where they overlap.
fn with_caller(ours: &str, caller: Option<String>, separator: char) -> String {
    match caller {
        Some(theirs) if !theirs.trim().is_empty() => format!("{ours}{separator}{theirs}"),
        _ => ours.to_owned(),
    }
}

/// Lines of a step's output the driver repeats in the step's summary.
#[must_use]
pub(crate) fn is_summary_line(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("Summary [") || line.starts_with("pending ")
}

/// Whether a line starts a sanitizer report or a Miri error.
#[must_use]
pub(crate) fn is_report_line(line: &str) -> bool {
    [
        "ERROR: AddressSanitizer",
        "WARNING: ThreadSanitizer",
        "ERROR: LeakSanitizer",
        "WARNING: ASan ",
        "error: Undefined Behavior",
    ]
    .iter()
    .any(|marker| line.contains(marker))
}

/// The output of one command, as the driver saw it.
#[derive(Debug, Default)]
struct Seen {
    success: bool,
    reports: usize,
    summary: Vec<String>,
    /// Everything the command printed, when the step's output is held back
    /// until it ends (`--jobs` above 1).
    held: Vec<u8>,
}

/// Where a step's output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    /// Printed as it comes.
    Live,
    /// Kept and printed when the step ends, so steps that run at once do
    /// not interleave.
    Held,
}

/// Runs `cmd`, forwarding or holding its output and appending it to `log`
/// as it comes, and scans its lines.
fn run_scanned(mut cmd: Command, output: Output, log: Option<&Path>) -> Result<Seen, String> {
    let log = match log {
        Some(path) => Some(Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| format!("{}: {e}", path.display()))?,
        )),
        None => None,
    };
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {cmd:?}: {e}"))?;
    let stdout = child.stdout.take().ok_or("stdout is not piped")?;
    let stderr = child.stderr.take().ok_or("stderr is not piped")?;
    let seen = Mutex::new(Seen::default());
    std::thread::scope(|scope| {
        scope.spawn(|| scan(stdout, false, output, &seen, log.as_ref()));
        scope.spawn(|| scan(stderr, true, output, &seen, log.as_ref()));
    });
    let status = child.wait().map_err(|e| e.to_string())?;
    let mut seen = seen
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    seen.success = status.success();
    Ok(seen)
}

fn scan(
    pipe: impl Read,
    is_stderr: bool,
    output: Output,
    seen: &Mutex<Seen>,
    log: Option<&Mutex<std::fs::File>>,
) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        // A command killed mid-line (`test x ... ` of a test that never
        // ended) still leaves the driver's own lines at a line's start.
        if line.last() != Some(&b'\n') {
            line.push(b'\n');
        }
        if let Some(log) = log {
            // A full disk loses log lines, not the step.
            let _ = log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .write_all(&line);
        }
        let text = String::from_utf8_lossy(&line);
        let mut seen = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if is_report_line(&text) {
            seen.reports = seen.reports.saturating_add(1);
        }
        if is_summary_line(&text) {
            seen.summary.push(text.trim().to_owned());
        }
        match output {
            Output::Held => seen.held.extend_from_slice(&line),
            Output::Live => {
                drop(seen);
                // A closed terminal is not the step's failure.
                let _ = if is_stderr {
                    std::io::stderr().write_all(&line)
                } else {
                    std::io::stdout().write_all(&line)
                };
            }
        }
    }
}

/// The result of one step.
#[derive(Debug)]
struct Outcome {
    name: String,
    success: bool,
    line: String,
}

/// The fixed context of a run.
#[derive(Debug)]
struct Context {
    root: PathBuf,
    sanitizer: Sanitizer,
    target_dir: PathBuf,
    host: String,
    linux: bool,
    log_dir: Option<PathBuf>,
    no_run: bool,
}

impl Context {
    /// The log file of `step` (`<log dir>/<sanitizer>-<step>.log`), if the
    /// run keeps logs.
    fn log(&self, step: &str) -> Option<PathBuf> {
        self.log_dir
            .as_ref()
            .map(|dir| dir.join(format!("{}-{step}.log", self.sanitizer.name())))
    }

    /// `cargo +<nightly> <args>` with the build variables removed.
    fn cargo(&self) -> Command {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(&self.root).arg(format!("+{NIGHTLY}"));
        for var in BUILD_VARIABLES.into_iter().chain(MODE_VARIABLES) {
            cmd.env_remove(var);
        }
        cmd
    }

    /// `cargo +<nightly> <subcommand…> --locked -Zbuild-std --target <host>
    /// --target-dir <dir>` with the sanitizer's flags and the step's
    /// environment.
    fn sanitized(&self, subcommand: &[&str], leaks: Leaks) -> Command {
        let mut cmd = self.cargo();
        let name = self.sanitizer.name();
        let flags = format!("-Zsanitizer={name} --cfg cheby_sanitize=\"{name}\"");
        cmd.args(subcommand)
            .args(["--locked", "-Zbuild-std", "--target"])
            .arg(&self.host)
            .arg("--target-dir")
            .arg(&self.target_dir)
            .env("RUSTFLAGS", &flags)
            .env("RUSTDOCFLAGS", &flags)
            .env("CHEBY_RT_TEST_EMULATED", "1")
            .env("CHEBY_HARNESS_SCALE", HARNESS_SCALE.to_string());
        let suppressions = self.root.join(".github/tsan-suppressions.txt");
        if let Some((var, options)) =
            sanitizer_options(self.sanitizer, leaks, self.linux, &suppressions)
        {
            cmd.env(var, with_caller(&options, std::env::var(var).ok(), ':'));
        }
        cmd
    }

    fn miri(&self) -> Command {
        let mut cmd = self.cargo();
        cmd.args([
            "miri",
            "nextest",
            "run",
            "--locked",
            "-p",
            "cheby_runtime",
            "--lib",
        ])
        .arg("--target-dir")
        .arg(&self.target_dir)
        .env(
            "MIRIFLAGS",
            with_caller(MIRIFLAGS, std::env::var("MIRIFLAGS").ok(), ' '),
        )
        .env("PROPTEST_CASES", PROPTEST_CASES);
        cmd
    }
}

/// The steps that `--step` and `--shard` pick.
fn picked(args: &Args) -> Result<Vec<Planned>, String> {
    let planned = select(plan(args.sanitizer), &args.steps)?;
    match args.shard {
        Some(_) if args.sanitizer != Sanitizer::Miri => {
            Err("--shard applies to miri only".to_owned())
        }
        Some(shard) => Ok(in_shard(planned, shard)),
        None => Ok(planned),
    }
}

/// `cargo xtask sanitize`.
pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let planned = picked(args)?;
    let name = args.sanitizer.name();
    if args.build_cheby.is_some() && args.sanitizer == Sanitizer::Miri {
        return Err("--build-cheby applies to address and thread only".to_owned());
    }
    if args.list {
        for step in &planned {
            println!("{}", step.name);
            for command in &step.commands {
                println!("    {command}");
            }
        }
        return Ok(());
    }
    if args.sanitizer != Sanitizer::Miri && args.jobs.get() > 1 {
        return Err(format!(
            "--jobs applies to miri only: the {name} steps run their tests one at a time (D-725)"
        ));
    }
    let target_dir = match &args.target_dir {
        Some(dir) => crate::absolute(dir)?,
        None => root.join(format!("target/sanitize-{name}")),
    };
    let log_dir = match &args.log_dir {
        Some(dir) => {
            let dir = crate::absolute(dir)?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            Some(dir)
        }
        None => None,
    };
    let cx = Context {
        root: root.to_owned(),
        sanitizer: args.sanitizer,
        host: host_triple()?,
        linux: cfg!(target_os = "linux"),
        target_dir,
        log_dir,
        no_run: args.no_run,
    };
    if let Some(path) = &args.build_cheby {
        let path = crate::absolute(path)?;
        let cheby = build_cheby(&cx, Leaks::Off)?;
        std::fs::copy(&cheby, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("sanitize {name}: built `cheby` at {}", path.display());
        return Ok(());
    }
    println!(
        "sanitize {name}: {} step(s) on {NIGHTLY} for {}, target directory {}",
        planned.len(),
        cx.host,
        cx.target_dir.display()
    );
    let start = Instant::now();
    let outcomes = match args.sanitizer {
        Sanitizer::Miri => run_miri(&cx, &planned, args.jobs)?,
        Sanitizer::Address | Sanitizer::Thread => {
            let all = steps();
            let mut outcomes = Vec::new();
            for step in all
                .iter()
                .filter(|step| planned.iter().any(|p| p.name == step.name))
            {
                println!("sanitize {name} {}: starting", step.name);
                let outcome = run_step(&cx, step);
                println!("{}", outcome.line);
                outcomes.push(outcome);
            }
            outcomes
        }
    };
    let failed: Vec<_> = outcomes
        .iter()
        .filter(|o| !o.success)
        .map(|o| o.name.as_str())
        .collect();
    println!("sanitize {name}: summary");
    for outcome in &outcomes {
        println!("  {}", outcome.line);
    }
    println!(
        "sanitize {name}: {} step(s), {} passed, {} failed, in {}",
        outcomes.len(),
        outcomes.len().saturating_sub(failed.len()),
        failed.len(),
        seconds(start.elapsed())
    );
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "sanitize {name}: failed steps: {}",
            failed.join(", ")
        ))
    }
}

/// The host's target triple, from the nightly's `rustc -vV`.
fn host_triple() -> Result<String, String> {
    let mut cmd = Command::new("rustc");
    for var in BUILD_VARIABLES {
        cmd.env_remove(var);
    }
    let out = cmd
        .arg(format!("+{NIGHTLY}"))
        .arg("-vV")
        .output()
        .map_err(|e| format!("cannot run rustc +{NIGHTLY}: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return Err(format!(
            "`rustc +{NIGHTLY} -vV` failed; install the toolchain with \
             `rustup toolchain install {NIGHTLY} --component rust-src --component miri`:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    text.lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(|host| host.trim().to_owned())
        .ok_or_else(|| format!("`rustc +{NIGHTLY} -vV` names no host:\n{text}"))
}

fn seconds(elapsed: Duration) -> String {
    format!("{:.0} s", elapsed.as_secs_f64())
}

/// Runs one address or thread step: each command's build (`--no-run`),
/// then its tests.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per action, each with its timing and its notes"
)]
fn run_step(cx: &Context, step: &Step) -> Outcome {
    let name = cx.sanitizer.name();
    let mut build_time = Duration::ZERO;
    let mut test_time = Duration::ZERO;
    let mut success = true;
    let mut reports: usize = 0;
    let mut summary = Vec::new();
    let mut notes = Vec::new();
    let log = cx.log(step.name);
    for action in &step.actions {
        match action {
            Action::Test { env, args } => {
                let args = test_args(args, cx.sanitizer);
                let started = Instant::now();
                let mut no_run = cx.sanitized(&["nextest", "run"], step.leaks);
                no_run.args(&args).arg("--no-run");
                let built = run_scanned(no_run, Output::Live, log.as_deref());
                build_time = build_time.saturating_add(started.elapsed());
                match built {
                    Ok(seen) if seen.success => {}
                    Ok(_) => {
                        success = false;
                        notes.push("build failed".to_owned());
                        continue;
                    }
                    Err(e) => {
                        success = false;
                        notes.push(e);
                        continue;
                    }
                }
                if cx.no_run {
                    continue;
                }
                let started = Instant::now();
                // One cache and one verdict directory per command, as one
                // harness process had (D-1554, D-1556).
                let dirs = HarnessCache::create("sanitize").and_then(|cache| {
                    FreshDir::create("cheby-sanitize-verdicts").map(|verdicts| (cache, verdicts))
                });
                let (cache, verdicts) = match dirs {
                    Ok(dirs) => dirs,
                    Err(e) => {
                        success = false;
                        notes.push(e);
                        continue;
                    }
                };
                let mut test = cx.sanitized(&["nextest", "run"], step.leaks);
                test.args(&args)
                    .env(KEEP_CACHE_ENV, cache.path())
                    .env(VERDICTS_ENV, verdicts.path());
                for (key, value) in env {
                    test.env(key, value);
                }
                let ran = run_scanned(test, Output::Live, log.as_deref());
                match merged_summary(verdicts.path()) {
                    Ok(pending) => {
                        print!("{pending}");
                        summary.extend(
                            pending
                                .lines()
                                .filter(|line| line.starts_with("pending "))
                                .map(str::to_owned),
                        );
                    }
                    Err(e) => notes.push(e),
                }
                match ran {
                    Ok(seen) => {
                        success &= seen.success && seen.reports == 0;
                        reports = reports.saturating_add(seen.reports);
                        summary.extend(seen.summary);
                    }
                    Err(e) => {
                        success = false;
                        notes.push(e);
                    }
                }
                test_time = test_time.saturating_add(started.elapsed());
            }
            Action::Archive => {
                let started = Instant::now();
                let built = build_archive(cx, step.leaks, log.as_deref());
                build_time = build_time.saturating_add(started.elapsed());
                if let Err(e) = built {
                    success = false;
                    notes.push(e);
                }
            }
            Action::ExamplesPoisonOff => {
                let started = Instant::now();
                let cheby = build_cheby(cx, step.leaks);
                build_time = build_time.saturating_add(started.elapsed());
                if cx.no_run {
                    if let Err(e) = cheby {
                        success = false;
                        notes.push(e);
                    }
                    continue;
                }
                let started = Instant::now();
                match cheby.and_then(|cheby| examples_poison_off(cx, &cheby, step.leaks)) {
                    Ok(result) => {
                        success &= result.success;
                        reports = reports.saturating_add(result.reports);
                        summary.push(result.summary);
                    }
                    Err(e) => {
                        success = false;
                        notes.push(e);
                    }
                }
                test_time = test_time.saturating_add(started.elapsed());
            }
        }
    }
    let mut line = format!(
        "sanitize {name} {}: {} (build {}, tests {}), reports {reports}",
        step.name,
        if success { "ok" } else { "FAILED" },
        seconds(build_time),
        seconds(test_time),
    );
    for part in notes.iter().chain(&summary) {
        line.push_str(" | ");
        line.push_str(part);
    }
    Outcome {
        name: step.name.to_owned(),
        success,
        line,
    }
}

/// Builds the sanitized runtime archive next to the sanitized `cheby`
/// (D-929, D-1337).
fn build_archive(cx: &Context, leaks: Leaks, log: Option<&Path>) -> Result<(), String> {
    let mut cmd = cx.sanitized(&["build"], leaks);
    cmd.args(["-p", "cheby_rt_exe"]);
    if run_scanned(cmd, Output::Live, log)?.success {
        Ok(())
    } else {
        Err("cannot build the sanitized archive".to_owned())
    }
}

/// Builds the sanitized `cheby` and returns its path, from cargo's JSON
/// messages (the layout of the target directory is cargo's business).
fn build_cheby(cx: &Context, leaks: Leaks) -> Result<PathBuf, String> {
    let mut cmd = cx.sanitized(&["build"], leaks);
    cmd.args([
        "-p",
        "cheby_cli",
        "--bin",
        "cheby",
        "--message-format=json-render-diagnostics",
    ]);
    let seen = run_scanned(cmd, Output::Held, None)?;
    let text = String::from_utf8_lossy(&seen.held);
    let mut executable = None;
    for line in text.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            // Diagnostics and cargo's own lines.
            println!("{line}");
            continue;
        };
        if message.get("reason").and_then(|v| v.as_str()) == Some("compiler-artifact")
            && message.pointer("/target/name").and_then(|v| v.as_str()) == Some("cheby")
            && let Some(path) = message.get("executable").and_then(|v| v.as_str())
        {
            executable = Some(PathBuf::from(path));
        }
    }
    match (seen.success, executable) {
        (true, Some(path)) => Ok(path),
        (true, None) => Err("cargo built no `cheby` executable".to_owned()),
        (false, _) => Err("cannot build the sanitized `cheby`".to_owned()),
    }
}

/// The result of the poison-off pass.
#[derive(Debug)]
struct PassResult {
    success: bool,
    reports: usize,
    summary: String,
}

/// The words that follow `cheby run` for `ex`, with `--` before them, and
/// the environment of its run, both with `{http_fixture}` expanded (D-1027).
fn poison_off_args(
    ex: &example::Example,
    goldens: &example::Goldens,
) -> Result<example::RunArgs, String> {
    let mut run = ex.run_args(goldens)?;
    if !run.args.is_empty() {
        run.args.insert(0, "--".to_owned());
    }
    Ok(run)
}

/// Runs every example's run trial with the sanitized `cheby` and
/// `CHEBY_RT_POISON=0`, as the conformance harness runs the base trial
/// (the example's `env` file, `NO_COLOR=1`, no `CHEBY_THREADS` or
/// `CHEBY_RC`), and compares the result with the goldens. Examples follow
/// `tests/milestone` as the harness does (D-288, D-544): an example of a
/// later milestone is not run, and one of the milestone in progress is
/// judged by `CHEBY_PENDING`.
fn examples_poison_off(cx: &Context, cheby: &Path, leaks: Leaks) -> Result<PassResult, String> {
    let setting = Setting::read(&cx.root)?;
    let verdicts = Verdicts::from_env()?;
    let timeout = process::scale_timeout(Duration::from_secs(60), HARNESS_SCALE);
    let suppressions = cx.root.join(".github/tsan-suppressions.txt");
    let options = sanitizer_options(cx.sanitizer, leaks, cx.linux, &suppressions);
    let (mut passed, mut failed, mut skipped, mut reports) = (0_usize, 0_usize, 0_usize, 0_usize);
    for ex in example::all(&cx.root)? {
        let expectation = setting.expectation(ex.config.milestone);
        if ex.config.skip_run || expectation == Expectation::Fail {
            skipped = skipped.saturating_add(1);
            continue;
        }
        let goldens = ex.goldens()?;
        let mut cmd = Command::new(cheby);
        cmd.arg("--color=never").arg("run").current_dir(&ex.dir);
        crate::cache::apply(&mut cmd)?;
        let run = poison_off_args(&ex, &goldens)?;
        cmd.args(&run.args);
        for var in MODE_VARIABLES {
            cmd.env_remove(var);
        }
        threads::apply(
            &mut cmd,
            &threads::child_env(&run.env, threads::Variant::Unset),
        );
        cmd.env("CHEBY_RT_POISON", "0");
        if let Some((var, value)) = &options {
            cmd.env(var, with_caller(value, std::env::var(var).ok(), ':'));
        }
        let out = process::run(cmd, goldens.stdin.as_deref().map(str::as_bytes), timeout)?;
        let found = out.stderr.lines().filter(|l| is_report_line(l)).count();
        reports = reports.saturating_add(found);
        let result = judge_run(&goldens, &out, found);
        let name = format!("{}@poison=off", ex.name);
        match verdicts.judge(&name, ex.config.milestone, expectation, result) {
            Ok(()) => {
                passed = passed.saturating_add(1);
                println!("ok    {name}");
            }
            Err(why) => {
                failed = failed.saturating_add(1);
                println!("FAIL  {name}: {why}");
            }
        }
    }
    verdicts.report("examples with CHEBY_RT_POISON=0");
    Ok(PassResult {
        success: failed == 0,
        reports,
        summary: format!(
            "examples poison off: {passed} passed, {failed} failed, {skipped} not run \
             (skip-run or a later milestone)"
        ),
    })
}

fn judge_run(
    goldens: &example::Goldens,
    out: &process::RunOutput,
    reports: usize,
) -> Result<(), String> {
    if reports > 0 {
        return Err(format!("{reports} sanitizer report(s)\n{}", out.stderr));
    }
    let expected_exit = goldens.exit.unwrap_or(0);
    if out.timed_out || out.status != Some(expected_exit) {
        return Err(format!(
            "expected exit code {expected_exit}, got {}\nstderr:\n{}",
            out.describe_status(),
            out.stderr
        ));
    }
    let stdout = goldens.stdout.as_deref().ok_or("missing expected.stdout")?;
    golden::compare("stdout", stdout, &out.stdout)?;
    golden::compare(
        "stderr",
        goldens.stderr.as_deref().unwrap_or(""),
        &out.stderr,
    )
}

/// Builds the Miri test binary once, then runs the groups, `jobs` at a
/// time, each with its output held back until it ends when `jobs` is above
/// 1.
fn run_miri(cx: &Context, planned: &[Planned], jobs: NonZeroUsize) -> Result<Vec<Outcome>, String> {
    let groups: Vec<&MiriGroup> = MIRI_GROUPS
        .iter()
        .filter(|g| planned.iter().any(|p| p.name == format!("miri-{}", g.name)))
        .collect();
    let started = Instant::now();
    let mut no_run = cx.miri();
    no_run.arg("--no-run");
    let built = run_scanned(no_run, Output::Live, cx.log("build").as_deref())?;
    println!(
        "sanitize miri build: {} in {}",
        if built.success { "ok" } else { "FAILED" },
        seconds(started.elapsed())
    );
    if !built.success {
        return Err("cannot build the runtime's tests under Miri".to_owned());
    }
    if cx.no_run {
        return Ok(Vec::new());
    }
    let output = if jobs.get() > 1 {
        Output::Held
    } else {
        Output::Live
    };
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Outcome)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs.get().min(groups.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(group) = groups.get(index) else {
                        break;
                    };
                    let outcome = run_miri_group(cx, group, output);
                    results
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((index, outcome));
                }
            });
        }
    });
    let mut results = results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, outcome)| outcome).collect())
}

fn run_miri_group(cx: &Context, group: &MiriGroup, output: Output) -> Outcome {
    let step = format!("miri-{}", group.name);
    if output == Output::Live {
        println!("sanitize miri {step}: starting");
    }
    let started = Instant::now();
    let mut cmd = cx.miri();
    // nextest prints each test's time, so a test that outgrows Miri shows
    // in the log. One test at a time: `--jobs` runs groups at once.
    cmd.args(["-j", "1", "-E"]).arg(miri_filterset(group));
    let seen = run_scanned(cmd, output, cx.log(group.name).as_deref());
    let elapsed = started.elapsed();
    let (success, mut line) = match &seen {
        Ok(seen) => {
            let success = seen.success && seen.reports == 0;
            (
                success,
                format!(
                    "sanitize miri {step}: {} in {}, reports {}",
                    if success { "ok" } else { "FAILED" },
                    seconds(elapsed),
                    seen.reports
                ),
            )
        }
        Err(e) => (false, format!("sanitize miri {step}: FAILED: {e}")),
    };
    if let Ok(seen) = &seen {
        for part in &seen.summary {
            line.push_str(" | ");
            line.push_str(part);
        }
    }
    {
        // One group's output and its line stay together.
        let mut out = std::io::stdout().lock();
        if let Ok(seen) = &seen {
            let _ = out.write_all(&seen.held);
        }
        let _ = writeln!(out, "{line}");
    }
    Outcome {
        name: step,
        success,
        line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    #[derive(Debug, clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    fn parse(words: &[&str]) -> Result<Args, clap::Error> {
        Cli::try_parse_from(std::iter::once("sanitize").chain(words.iter().copied()))
            .map(|cli| cli.args)
    }

    fn names(sanitizer: Sanitizer) -> Vec<String> {
        plan(sanitizer).into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn arguments_parse() {
        let args = parse(&["thread"]).unwrap();
        assert_eq!(args.sanitizer, Sanitizer::Thread);
        assert!(args.steps.is_empty() && !args.list && args.target_dir.is_none());
        assert_eq!(args.jobs.get(), 1);

        let args = parse(&[
            "miri",
            "--step",
            "miri-hamt",
            "--step",
            "miri-rc",
            "--list",
            "--target-dir",
            "/tmp/x",
            "--jobs",
            "3",
            "--log-dir",
            "/tmp/logs",
        ])
        .unwrap();
        assert_eq!(args.sanitizer, Sanitizer::Miri);
        assert_eq!(args.steps, ["miri-hamt", "miri-rc"]);
        assert!(args.list);
        assert_eq!(args.target_dir.as_deref(), Some(Path::new("/tmp/x")));
        assert_eq!(args.jobs.get(), 3);
        assert_eq!(args.log_dir.as_deref(), Some(Path::new("/tmp/logs")));

        assert_eq!(parse(&["address"]).unwrap().sanitizer, Sanitizer::Address);
        assert!(!parse(&["address"]).unwrap().no_run);
        assert!(parse(&["address", "--no-run"]).unwrap().no_run);
        let args = parse(&["address", "--build-cheby", "/tmp/cheby"]).unwrap();
        assert_eq!(args.build_cheby.as_deref(), Some(Path::new("/tmp/cheby")));
        assert!(parse(&["address", "--build-cheby", "/tmp/c", "--list"]).is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["memory"]).is_err());
        assert!(parse(&["miri", "--jobs", "0"]).is_err());

        assert_eq!(parse(&["miri", "--shard", "2/4"]).unwrap().shard, Some(2));
        assert_eq!(parse(&["miri"]).unwrap().shard, None);
        for bad in ["0/4", "5/4", "1/3", "2", "a/4", "2/b"] {
            assert!(parse(&["miri", "--shard", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["miri", "--shard", "1/4", "--step", "miri-num"]).is_err());
        let err = picked(&parse(&["address", "--shard", "1/4"]).unwrap()).unwrap_err();
        assert!(err.contains("miri only"), "{err}");
    }

    #[test]
    fn the_steps_follow_the_plan() {
        assert_eq!(
            names(Sanitizer::Address),
            [
                "runtime",
                "runtime-stress",
                "jit",
                "ui-deadlock",
                "ui-property",
                "conformance",
                "aot",
                "examples-poison-off",
                "repl"
            ]
        );
        assert_eq!(
            names(Sanitizer::Thread),
            [
                "runtime",
                "runtime-stress",
                "jit",
                "ui-deadlock",
                "ui-property",
                "conformance",
                "aot",
                "repl"
            ]
        );
        let thread = plan(Sanitizer::Thread);
        let runtime = &thread[0].commands;
        assert_eq!(
            runtime,
            &["cargo nextest run -p cheby_runtime --lib -j 1 -E 'not test(~models::)'"]
        );
        assert_eq!(
            thread[1].commands,
            [
                "CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_runtime --lib -j 1 \
                 -E 'not test(~models::)'"
            ]
        );
        assert_eq!(
            thread[3].commands,
            [
                "CHEBY_THREADS=4 CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_cli \
                 --test ui -j 1 -E 'test(~10-concurrency/deadlock/) & not test(~@js)'",
                "CHEBY_THREADS=2 CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_cli \
                 --test ui -j 1 -E 'test(~10-concurrency/deadlock/) & not test(~@js)'"
            ]
        );
        // D-2041: the property UI tests, whose cases take turns.
        assert_eq!(
            thread[4].commands,
            [
                "CHEBY_THREADS=4 CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_cli \
                 --test ui -j 1 -E '(test(~13-tooling/property/) | test(~10-concurrency/property/)) & not test(~@js)'",
                "CHEBY_THREADS=2 CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_cli \
                 --test ui -j 1 -E '(test(~13-tooling/property/) | test(~10-concurrency/property/)) & not test(~@js)'"
            ]
        );
        assert!(
            thread[5].commands[0]
                .ends_with("--test conformance -j 1 -E 'test(~@threads=) & not test(~@threads=1)'")
        );
        assert_eq!(
            thread[6].commands,
            [
                "cargo build -p cheby_rt_exe",
                "CHEBY_THREADS=4 CHEBY_RT_STRESS_MIGRATE=1 cargo nextest run -p cheby_cli \
                 --test conformance -j 1 -E 'test(~@aot)'"
            ]
        );
        assert_eq!(
            thread[7].commands,
            ["cargo nextest run -p cheby_cli --test repl -j 1"]
        );
    }

    #[test]
    fn leak_checking_follows_the_step() {
        let on: Vec<_> = steps()
            .into_iter()
            .filter(|s| s.leaks == Leaks::On)
            .map(|s| s.name)
            .collect();
        assert_eq!(
            on,
            [
                "jit",
                "ui-deadlock",
                "ui-property",
                "conformance",
                "aot",
                "examples-poison-off"
            ]
        );
        let supp = Path::new("/r/.github/tsan-suppressions.txt");
        let (var, linux_on) = sanitizer_options(Sanitizer::Address, Leaks::On, true, supp).unwrap();
        assert_eq!(var, "ASAN_OPTIONS");
        assert!(linux_on.ends_with(":detect_leaks=1"));
        let (_, linux_off) = sanitizer_options(Sanitizer::Address, Leaks::Off, true, supp).unwrap();
        assert!(linux_off.ends_with(":detect_leaks=0"));
        let (_, mac) = sanitizer_options(Sanitizer::Address, Leaks::On, false, supp).unwrap();
        assert!(!mac.contains("detect_leaks"));
        let (var, tsan) = sanitizer_options(Sanitizer::Thread, Leaks::On, true, supp).unwrap();
        assert_eq!(var, "TSAN_OPTIONS");
        assert!(tsan.ends_with(":suppressions=/r/.github/tsan-suppressions.txt"));
        assert!(sanitizer_options(Sanitizer::Miri, Leaks::On, true, supp).is_none());
        assert_eq!(with_caller("a=1", Some("b=2".to_owned()), ':'), "a=1:b=2");
        assert_eq!(with_caller("a=1", Some(" ".to_owned()), ':'), "a=1");
        assert_eq!(with_caller("-Za", None, ' '), "-Za");
    }

    /// Both workflows name [`NIGHTLY`] and no other dated nightly, so a bump
    /// that misses a line fails here and not in a scheduled run on `main`.
    #[test]
    fn the_workflows_hold_the_dated_nightly() {
        for name in ["nightly.yml", "miri.yml"] {
            let workflow = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../.github/workflows")
                .join(name);
            let text = std::fs::read_to_string(&workflow).unwrap();
            let dated: Vec<&str> = text
                .match_indices("nightly-20")
                .filter_map(|(at, _)| text.get(at..at.saturating_add(NIGHTLY.len())))
                .collect();
            assert!(!dated.is_empty(), "{name} names no dated nightly");
            assert!(dated.iter().all(|d| *d == NIGHTLY), "{name}: {dated:?}");
        }
    }

    /// D-863: a per-step option is named, with its cause, in the workflow's
    /// header. Review finding MEM2-1 of gate 2: the header gave unscanned
    /// fiber stacks as the cause for the program steps, which are root
    /// regions under the address cfg; the reports come from D-539's static
    /// constants, held only in the JIT's data memory, and from the REPL's
    /// session values, which it never frees (D-547, D-458).
    #[test]
    fn the_header_names_why_leak_checking_is_off() {
        let workflow =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../.github/workflows/nightly.yml");
        let text = std::fs::read_to_string(&workflow).unwrap();
        let paragraph: String = text
            .lines()
            .skip_while(|line| !line.starts_with("#   LeakSanitizer is on"))
            .take_while(|line| !line.starts_with("#   A report whose"))
            .map(|line| line.trim_start_matches('#').trim())
            .collect::<Vec<_>>()
            .join(" ");
        for step in steps() {
            assert!(
                paragraph.contains(&format!("`{}`", step.name)),
                "the header's LeakSanitizer paragraph does not name `{}`: {paragraph}",
                step.name
            );
        }
        for cause in ["D-539", "D-547", "cb$const$", "D-708, D-859"] {
            assert!(paragraph.contains(cause), "no {cause}: {paragraph}");
        }
        assert!(
            !paragraph.contains("stacks it does not scan"),
            "{paragraph}"
        );
    }

    #[test]
    fn the_miri_subset_is_the_planned_one() {
        let filters: Vec<_> = MIRI_GROUPS.iter().map(|g| g.filter).collect();
        let mut expected = vec![
            "abi::",
            "values::",
            "string::",
            "rc::",
            "hamt::",
            "list::",
            "text::",
            "bytes::",
            "num::",
            "generic::",
            "layout::",
            "alloc::",
            "locate_tests::",
            "backtrace_tests::",
            "sched::timer::tests::miri_timer_",
        ];
        let mut sorted = filters.clone();
        sorted.sort_unstable();
        expected.sort_unstable();
        assert_eq!(sorted, expected);
        let steps = names(Sanitizer::Miri);
        assert!(steps.iter().all(|s| s.starts_with("miri-")));
        let mut unique = steps.clone();
        unique.dedup();
        assert_eq!(unique.len(), steps.len());
        // Every skip has a reason, and no group reaches the scheduler, the
        // pool, io, entries or the models.
        for group in MIRI_GROUPS {
            assert!(group.skips.iter().all(|(_, why)| !why.trim().is_empty()));
            for out in ["fiber_ops::", "pool::", "io::", "entry::", "models::"] {
                assert!(!group.filter.contains(out), "{}", group.name);
            }
        }
        assert_eq!(
            MIRIFLAGS,
            "-Zmiri-permissive-provenance -Zmiri-disable-isolation -Zmiri-ignore-leaks"
        );
    }

    #[test]
    fn steps_are_selected_by_name() {
        let all = plan(Sanitizer::Address);
        let picked = select(all.clone(), &["repl".to_owned(), "runtime".to_owned()]).unwrap();
        // The plan's order, not the command line's.
        let picked: Vec<_> = picked.into_iter().map(|p| p.name).collect();
        assert_eq!(picked, ["runtime", "repl"]);
        assert_eq!(select(all.clone(), &[]).unwrap().len(), all.len());
        let err = select(plan(Sanitizer::Thread), &["examples-poison-off".to_owned()]).unwrap_err();
        assert!(err.contains("no step `examples-poison-off`"), "{err}");
    }

    /// D-1027: the poison-off pass gives 031 the fixture's URL, never the
    /// placeholder, and an example without one its goldens as they are.
    #[test]
    fn poison_off_args_expand_the_http_fixture() {
        let examples = example::all(&cheby_test_support::repo_root()).unwrap();
        let find = |name: &str| examples.iter().find(|ex| ex.name == name).unwrap();
        let scraper = find("031_web_scraper");
        let goldens = scraper.goldens().unwrap();
        assert_eq!(goldens.args, [example::HTTP_FIXTURE]);
        let run = poison_off_args(scraper, &goldens).unwrap();
        assert!(
            !run.args
                .iter()
                .any(|arg| arg.contains(example::HTTP_FIXTURE)),
            "{:?}",
            run.args
        );
        assert_eq!(run.args.len(), 2, "{:?}", run.args);
        assert_eq!(run.args[0], "--");
        assert!(run.args[1].starts_with("http://"), "{:?}", run.args);
        let hello = find("001_hello_world");
        let goldens = hello.goldens().unwrap();
        let run = poison_off_args(hello, &goldens).unwrap();
        assert_eq!((run.args, run.env), (goldens.args, goldens.env));
        let greet = find("002_greet");
        let goldens = greet.goldens().unwrap();
        let run = poison_off_args(greet, &goldens).unwrap();
        assert_eq!(run.args[0], "--");
        assert_eq!(run.args[1..], goldens.args);
    }

    #[test]
    fn output_lines_are_recognized() {
        assert!(is_summary_line(
            "     Summary [  12.304s] 3 tests run: 3 passed, 0 skipped"
        ));
        assert!(is_summary_line("pending examples: 0 of 2 pass"));
        assert!(!is_summary_line(
            "        PASS [   0.040s] cheby_runtime foo"
        ));
        assert!(is_report_line(
            "==123==ERROR: AddressSanitizer: stack-buffer-overflow"
        ));
        assert!(is_report_line(
            "WARNING: ThreadSanitizer: data race (pid=1)"
        ));
        assert!(is_report_line(
            "==9==ERROR: LeakSanitizer: detected memory leaks"
        ));
        assert!(is_report_line(
            "==1==WARNING: ASan is ignoring requested __asan_handle_no_return"
        ));
        assert!(is_report_line(
            "error: Undefined Behavior: constructing invalid value"
        ));
        assert!(!is_report_line("test sched::deadlock_tests::x ... ok"));
    }

    /// nextest takes the union of several `-E`, so the thread sanitizer's
    /// skips join the conformance step's own filterset.
    #[test]
    fn timing_skips_join_the_filterset() {
        let args = [
            "-p",
            "cheby_cli",
            "--test",
            "conformance",
            "-E",
            "test(~@aot)",
        ];
        let out = test_args(&args, Sanitizer::Thread);
        if THREAD_TIMING_SKIPS.is_empty() {
            assert_eq!(out, args);
        } else {
            assert_eq!(out.iter().filter(|a| *a == "-E").count(), 1);
            assert!(out[5].starts_with("(test(~@aot)) & not test(~"), "{out:?}");
        }
        assert_eq!(test_args(&args, Sanitizer::Address), args);
    }

    /// D-1663: every group is in one of the shards, no shard is empty, and
    /// `miri.yml`'s matrix runs each shard once with the table's count.
    #[test]
    fn the_miri_shards_cover_every_group() {
        let all = names(Sanitizer::Miri);
        let mut covered = Vec::new();
        for shard in 1..=MIRI_SHARDS {
            let steps: Vec<_> = in_shard(plan(Sanitizer::Miri), shard)
                .into_iter()
                .map(|p| p.name)
                .collect();
            assert!(!steps.is_empty(), "shard {shard} has no group");
            covered.extend(steps);
        }
        covered.sort_unstable();
        let mut expected = all;
        expected.sort_unstable();
        assert_eq!(covered, expected);
        let workflow = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.github/workflows/miri.yml");
        let text = std::fs::read_to_string(&workflow).unwrap();
        let shards: Vec<String> = (1..=MIRI_SHARDS).map(|k| k.to_string()).collect();
        let matrix = format!("shard: [{}]", shards.join(", "));
        assert!(text.contains(&matrix), "miri.yml has no `{matrix}`");
        let flag = format!("--shard ${{{{ matrix.shard }}}}/{MIRI_SHARDS}");
        assert!(text.contains(&flag), "miri.yml has no `{flag}`");
    }

    #[test]
    fn miri_groups_filter_out_their_skips() {
        let num = MIRI_GROUPS.iter().find(|g| g.name == "num").unwrap();
        assert_eq!(
            miri_filterset(num),
            "test(~num::) & not test(~num::math::reference::tests::\
             exact_midpoints_of_pow_round_to_even) & not test(~num::math::accurate::tests::\
             constants_have_their_known_bits)"
        );
    }
}
