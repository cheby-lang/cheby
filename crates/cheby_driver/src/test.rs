//! `cheby test` (G4, §13.6, D-541) and the standard library's self-test
//! (H3, D-479, D-542).
//!
//! `cheby test [FILTER] [--module PATH]` checks the package, selects the
//! tests of its own modules whose full name `<module path> "<test name>"`
//! contains `FILTER` and that belong to `PATH` or a submodule of it,
//! compiles them in one JIT batch (`Roots::Tests`, D-265: tests are their
//! own units) and runs them, several at once (D-723). The report is
//! written by module path and then in source order, whatever order the
//! tests finish in. Standard output gets:
//!
//! ```text
//! test app "adds" ... ok
//! test app::util "splits" ... FAILED
//!
//! ---- app::util "splits" ----
//! panicked at src/util.cheby:12:10:
//! assertion failed: parts == ["a", "b"]
//!
//! test result: FAILED. 1 passed; 1 failed; 0 filtered out
//! ```
//!
//! A test's own output on both streams, and that of every fiber it starts,
//! is captured. Once the test has finished and every test before it has
//! been written, its output is replayed to the streams it was written to,
//! in write order, then its line is written (D-598, D-723, ADR-0062).
//! Under `CHEBY_UNWIND_EDGES=off`, D-742's measurement switch, a raise
//! ends the process at once (D-770), so the captured output of the tests
//! not yet written is lost; the switch is for measurements only. A
//! failure block holds the panic report (D-449), the text of the `Err` the
//! test returned (D-529), or, in a toolchain with debug assertions, D-458's
//! leak message when the test left objects of its accounting domain alive.
//! The summary is preceded by an empty line when anything was printed
//! before it. Compile errors stop the command before any test runs.
//!
//! Every test runs as a root fiber on a 64 MiB stack (D-596) in a group
//! and an accounting domain of its own (D-691, D-799), on one [`Runtime`]
//! per `cheby test` run and per std module batch (D-690), which reads
//! `CHEBY_THREADS` before the first test (D-658). At most as many tests run
//! at once as the runtime has threads when each one starts (§13.6). One
//! host thread starts them and waits for any of them on one channel; it
//! tears each test's group down when the test ends, in the order they end,
//! and judges the test on its own domain. Where fibers are not supported
//! (Windows until M6, D-714), tests run one after another on the thread
//! backend instead, uncaptured.
//!
//! Each selected test gets a session record (D-1830, D-1964): the run's
//! seed (`--seed`, 0 by default) and default number of cases (`--cases`,
//! 100), the test's full name and its entries of `cheby.failures`, which
//! `std::property`'s private kernels read. The session hands back the
//! number of properties the test started, a verdict on each entry that ran
//! and the cases that failed. The root package's `cheby.failures` is read
//! before anything is compiled, and one that does not parse is a tool error
//! (D-1828, D-1975). Each entry goes to the selected test of its name, is an
//! orphan when no test of that name exists on any target, or is left alone
//! outside the filter and `--module` and on another target (D-1974). After
//! the summary the entries are judged (`failures::judge_entries`), the file
//! is written when the run changed it, and the notes of the stale entries
//! and of a write that failed are returned for `cheby test` to print. A
//! terminated run writes no file and has no notes (D-1985). The file is
//! read again before it is written and replaced by a rename, so two runs at
//! once in one package can lose an entry: the last rename wins (D-1975). A
//! single file has sessions and no failure file (D-1976).
//!
//! The std self-test checks every shipped std module with its tests
//! (`Tests::All`), then builds and runs one batch per module, one test at a
//! time and uncaptured, through the same runner (D-837). Each std test gets
//! a session too: the seed of `cargo xtask test-std --seed`, 0 by default,
//! 100 cases, its full name `std::<module> "<name>"` and no entries; the
//! self-test reads no failure file (D-1983).
//! When a module's batch does not build, each of its tests is built alone,
//! so the ones that build still run. A module or test that does not build
//! is counted and reported with its codes; the other modules still run.
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cheby_diag::{Diagnostic, SourceMap};
use cheby_iface::{DefId, Ice, ModuleId, PackageId};
use cheby_jit::{Entry, Jit, JitError};
use cheby_mir::EntryKind;
use cheby_package::{Capabilities, Manifest, ModulePath, Target};
use cheby_runtime::alloc::{Domain, RUNTIME_KINDS};
use cheby_runtime::capture::{Capture, Chunk, Stream};
use cheby_runtime::entry::{
    DEFAULT_ROOT_STACK_SIZE, DEFAULT_STACK_SIZE, EntryConfig, EntryMode, EntryOutcome,
};
use cheby_runtime::fiber::StackError;
use cheby_runtime::property::{Session, SessionEntry, SessionInit, SessionResults};
use cheby_runtime::{DetachedGroup, RootDone, Runtime, RuntimeConfig, RuntimeError};
use cheby_types::thir;

use crate::backend::{self, Roots, TestRoot};
use crate::cache::index::CommandFamily;
use crate::examples::{Example, Examples, Run, Wanted};
use crate::failures::{self, FailureFile, RunOutcome, TestRun};
use crate::frontend::{self, Frontend};
use crate::js::{self, Host};
use crate::{CheckOutput, Error, Module, Package, parse_file, parse_module_path, std_lib};

/// Which tests `cheby test` runs (D-541).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is one flag of `cheby test`, as the CLI parses it"
)]
pub struct TestOptions {
    /// Selects the tests whose full name, `<module path> "<test name>"`,
    /// contains this text.
    pub filter: Option<String>,
    /// Selects the tests of this module and its submodules.
    pub module: Option<String>,
    /// `--deny-warnings`: a warning stops the command before any test is
    /// compiled (D-549).
    pub deny_warnings: bool,
    /// `--reuse-report`: the build also gives the reuse report of the
    /// package's code and tests units ([`TestProgram::reuse_report`],
    /// D-717). A test build can infer other borrow masks than `cheby run`
    /// (D-779, D-813), so its report can differ.
    pub reuse_report: bool,
    /// `--release`: the tests are compiled in the release profile; debug
    /// by default.
    pub profile: crate::Profile,
    /// `--seed`: the seed of the run's properties, from 0 to 2⁵³−1, and 0
    /// by default (D-1807, D-1980). The CLI resolves `--seed random`
    /// before the driver sees it.
    pub seed: i64,
    /// `--cases`: the number of cases of a property that sets none, from
    /// 1; `None` is 100 (D-1809).
    pub cases: Option<i64>,
    /// `--no-failure-file`: `cheby.failures` is neither read nor written
    /// (D-1828). Off by default, so the file is used.
    pub no_failure_file: bool,
    /// `--prune-failures`: the stale entries of `cheby.failures` are
    /// removed after the run (D-1829).
    pub prune_failures: bool,
    /// `--target js`: the host that runs the tests (D-2260, D-2262).
    /// `None` is the `native` target.
    pub js: Option<Host>,
}

impl TestOptions {
    /// The target that the tests are compiled for.
    const fn target(&self) -> Target {
        match self.js {
            Some(_) => Target::Js,
            None => Target::Native,
        }
    }

    /// The number of cases of a property that sets none: `--cases`, or 100
    /// (D-1809).
    #[must_use]
    pub fn default_cases(&self) -> i64 {
        self.cases.unwrap_or(DEFAULT_CASES)
    }
}

/// The number of cases of a property when neither `--cases` nor
/// `property::with_cases` sets one (D-1809).
const DEFAULT_CASES: i64 = 100;

/// The outcome of [`prepare_test`].
#[derive(Debug)]
pub enum PreparedTests {
    /// The package has errors; nothing was compiled and no test runs.
    CompileFailed(CheckOutput),
    /// The selected tests are compiled and ready to run.
    Ready(Box<TestProgram>),
}

/// One selected test.
#[derive(Clone, Debug)]
struct Selected {
    module: String,
    name: String,
    def: DefId,
    /// Its entries of the failure file, which its session hands its
    /// properties (D-1829, D-1830).
    entries: Vec<SessionEntry>,
    /// Whether it is a `should_panic` example, which passes when it panics
    /// (D-197).
    should_panic: bool,
}

/// An example that the check alone judged, as `no_run`, `compile_fail` and
/// one without a statement are (D-197).
#[derive(Clone, Debug)]
struct Judged {
    /// How many of the run's tests come before it in the report.
    after: usize,
    module: String,
    name: String,
    outcome: TestOutcome,
}

/// The failure block of a `compile_fail` example that compiles.
const COMPILED: &str = "the example is marked `compile_fail` and has no compile error\n";
/// The failure block of a `should_panic` example that ends.
const NO_PANIC: &str = "the example is marked `should_panic` and did not panic\n";

/// The outcome of a `should_panic` example that ended with `outcome`: it
/// passes when its failure is a panic.
fn expecting_panic(outcome: TestOutcome) -> TestOutcome {
    match outcome {
        TestOutcome::Passed => TestOutcome::Failed(NO_PANIC.to_owned()),
        TestOutcome::Failed(text) if text.starts_with("panicked at ") => TestOutcome::Passed,
        other @ (TestOutcome::Failed(_) | TestOutcome::NotBuilt(_)) => other,
    }
}

impl Selected {
    /// The test's session (D-1830, D-1964): the run's `seed` and default
    /// number of `cases`, the test's full name, D-541's `<module>
    /// "<name>"`, and its entries of the failure file.
    fn session(&self, seed: i64, cases: i64) -> SessionInit {
        SessionInit {
            seed,
            cases,
            name: format!("{} \"{}\"", self.module, self.name),
            entries: self.entries.clone(),
        }
    }
}

/// The failure file of a run that reads it (D-1828): the root package's
/// directory, the file as read before the compile, how the run's selection
/// sorts each of its entries, and whether `--prune-failures` was given.
#[derive(Debug)]
struct FailureState {
    root: PathBuf,
    file: FailureFile,
    kinds: Vec<failures::EntryKind>,
    prune: bool,
}

/// The compiled tests of a package, ready to run.
pub struct TestProgram {
    output: CheckOutput,
    /// The package name, `env::program_name()` while the tests run
    /// (D-369, D-578).
    package: String,
    code: Code,
    tests: Vec<Selected>,
    /// The examples that do not run, in the report's order.
    judged: Vec<Judged>,
    filtered_out: usize,
    /// The package's `[runtime]` stacks (D-660).
    stacks: Stacks,
    /// The runtime's thread count when an in-process host sets one
    /// ([`TestProgram::set_threads`]); `None` reads `CHEBY_THREADS`.
    threads: Option<usize>,
    /// The text of `--reuse-report`, empty without the flag.
    reuse_report: String,
    /// How the results are written ([`TestProgram::set_report`]).
    report: ReportStyle,
    /// The run's seed and default number of cases, which each test's
    /// session holds (D-1807, D-1809).
    seed: i64,
    cases: i64,
    /// The failure file, when the run reads and writes one (D-1828,
    /// D-1976).
    failures: Option<FailureState>,
}

/// The tests' code, and so what runs them.
enum Code {
    /// No test is selected.
    None,
    Native(Box<Jit>),
    /// A program for a JS host (D-2262).
    Js(js::test::Program),
    /// The bundle of a page's tests (D-2457), which only the page runs.
    Page(String),
}

/// The tests of a page (D-2457): what [`TestProgram::into_page`] gives.
#[derive(Debug)]
pub struct PageTests {
    /// The check's output, with its warnings.
    pub output: CheckOutput,
    /// The ES module whose `run(options)` runs the tests, in the order of
    /// [`PageTests::tests`], or `None` when no test is selected.
    pub program: Option<String>,
    pub tests: Vec<PageTest>,
    /// The examples that the check alone judged (D-197), with the number
    /// of tests that come before each in the report.
    pub judged: Vec<(usize, PageTest, Option<String>)>,
    /// How many tests the filter and `--module` left out.
    pub filtered_out: usize,
}

/// One test of a page.
#[derive(Clone, Debug)]
pub struct PageTest {
    pub module: String,
    pub name: String,
    /// It passes when its failure is a panic (D-197): the failure starts
    /// with `panicked at `, and a run without one fails with
    /// [`PageTest::NO_PANIC`].
    pub should_panic: bool,
}

impl PageTest {
    /// The failure of a `should_panic` example that did not panic.
    pub const NO_PANIC: &'static str = NO_PANIC;
}

/// How `cheby test` writes its results (D-1946).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportStyle {
    /// `--format json`: a line of JSON for each test, with the output it
    /// wrote and its failure, and one for the summary, in place of the
    /// text report and the replay of the tests' output.
    pub json: bool,
    /// `--report-failures-only`: a passing test gets no line, and the
    /// output it wrote is dropped.
    pub failures_only: bool,
}

/// The stacks of a test run (D-660): each test's root fiber gets `main`,
/// and the fibers it spawns get `fiber` unless they set their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stacks {
    /// The manifest's `main-stack`, the stack of each test (D-125, D-596).
    main: usize,
    /// The manifest's `fiber-stack`, the runtime's default fiber stack.
    fiber: usize,
}

impl Stacks {
    /// The defaults, for a run without a manifest: the std self-test.
    const DEFAULT: Self = Self {
        main: DEFAULT_ROOT_STACK_SIZE,
        fiber: DEFAULT_STACK_SIZE,
    };
}

impl std::fmt::Debug for TestProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestProgram")
            .field("output", &self.output)
            .field("package", &self.package)
            .field("tests", &self.tests)
            .field("filtered_out", &self.filtered_out)
            .field("stacks", &self.stacks)
            .field("threads", &self.threads)
            .field("reuse_report", &self.reuse_report)
            .finish_non_exhaustive()
    }
}

/// How one test ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestOutcome {
    Passed,
    /// The text of its failure block: the panic report, the `Err` text or
    /// the leak message, ending with a newline.
    Failed(String),
    /// The test did not build (std self-test only): its codes, such as
    /// `E0053, E0075`.
    NotBuilt(String),
}

/// One test and how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestResult {
    /// The test's name, as written.
    pub name: String,
    pub outcome: TestOutcome,
}

/// The tests of one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleTests {
    /// The module path, such as `app::util` or `std::list`.
    pub path: String,
    /// Set when the module's tests did not build at all (std self-test):
    /// the codes, such as `E0053, E0075`. Each test is then
    /// [`TestOutcome::NotBuilt`].
    pub not_built: Option<String>,
    /// The selected tests in source order.
    pub tests: Vec<TestResult>,
}

/// The results of a test run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestReport {
    /// The modules with selected tests, by module path.
    pub modules: Vec<ModuleTests>,
    /// How many tests the filter and `--module` left out.
    pub filtered_out: usize,
    /// Whether a write that has no `Result` failed and so ended the run
    /// (D-306, D-709), or a write of the report or of a test's captured
    /// output failed (D-834): the run stopped at
    /// once, printed nothing more, and `cheby test` exits with 1 (D-783).
    pub terminated: bool,
    /// How long the tests ran, from the first start to the last test's
    /// line, compile excluded. Informative: it is never printed.
    pub run_time: Duration,
    /// The std self-test's warnings in std modules, each rendered as
    /// `cheby check` prints it, in module order and then by place. Any
    /// of them fails the run (D-1955). `cheby test` leaves it empty.
    pub warnings: Vec<String>,
    /// The notes of the failure file, each a whole `note: …` line with its
    /// line break, to print to standard error after the summary: the stale
    /// entries in the file's order, then a write that failed (D-1829,
    /// D-1975). They do not change the exit status. A terminated run has
    /// none (D-1985).
    pub notes: Vec<String>,
}

/// Counts of one module or of a whole run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestCounts {
    pub passed: usize,
    pub failed: usize,
    pub not_built: usize,
}

impl TestCounts {
    fn of<'a>(tests: impl IntoIterator<Item = &'a TestResult>) -> Self {
        let mut counts = Self::default();
        for test in tests {
            let n = match test.outcome {
                TestOutcome::Passed => &mut counts.passed,
                TestOutcome::Failed(_) => &mut counts.failed,
                TestOutcome::NotBuilt(_) => &mut counts.not_built,
            };
            *n = n.saturating_add(1);
        }
        counts
    }
}

impl ModuleTests {
    #[must_use]
    pub fn counts(&self) -> TestCounts {
        TestCounts::of(&self.tests)
    }
}

impl TestReport {
    #[must_use]
    pub fn counts(&self) -> TestCounts {
        TestCounts::of(self.modules.iter().flat_map(|m| &m.tests))
    }

    /// Whether every selected test passed (also when none was selected),
    /// no write failure ended the run, and std had no warning (D-1955).
    #[must_use]
    pub fn success(&self) -> bool {
        let counts = self.counts();
        !self.terminated && counts.failed == 0 && counts.not_built == 0 && self.warnings.is_empty()
    }

    /// The exit status: 0 when every selected test passed, 1 otherwise
    /// (D-541, D-542), and 1 when a write failure ended the run (D-783).
    #[must_use]
    pub fn exit_status(&self) -> i32 {
        i32::from(!self.success())
    }

    /// The whole report of the std self-test (D-542): std's warnings, each
    /// followed by an empty line (D-1955), a line per test and per module
    /// or test that did not build, a block per failure, the counts per
    /// module and in total, and the summary line.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = String::new();
        for warning in &self.warnings {
            text.push_str(warning);
            text.push('\n');
        }
        for module in &self.modules {
            if let Some(codes) = &module.not_built {
                let _ = writeln!(text, "module {} did not build: {codes}", module.path);
                continue;
            }
            for test in &module.tests {
                let _ = match &test.outcome {
                    TestOutcome::NotBuilt(codes) => writeln!(
                        text,
                        "test {} \"{}\" did not build: {codes}",
                        module.path, test.name
                    ),
                    outcome => writeln!(text, "{}", test_line(&module.path, &test.name, outcome)),
                };
            }
        }
        for module in &self.modules {
            for test in &module.tests {
                if let TestOutcome::Failed(block) = &test.outcome {
                    let _ = write!(text, "\n{}", failure_block(&module.path, &test.name, block));
                }
            }
        }
        text.push_str("\ncounts per module:\n");
        for module in &self.modules {
            let c = module.counts();
            let _ = writeln!(
                text,
                "  {}: {} passed; {} failed; {} did not build",
                module.path, c.passed, c.failed, c.not_built
            );
        }
        let c = self.counts();
        let _ = writeln!(
            text,
            "  total: {} passed; {} failed; {} did not build; {} filtered out",
            c.passed, c.failed, c.not_built, self.filtered_out
        );
        let _ = write!(text, "\n{}", self.summary());
        text
    }

    /// The summary line of `--format json` (D-1946), with its line break.
    fn json_summary(&self) -> String {
        let c = self.counts();
        cheby_diag::render_json_object(
            "summary",
            &[
                ("passed", c.passed.to_string()),
                ("failed", c.failed.saturating_add(c.not_built).to_string()),
                ("filtered_out", self.filtered_out.to_string()),
            ],
        )
    }

    /// `test result: ok. 3 passed; 0 failed; 1 filtered out` (D-541), with
    /// `FAILED` when a test failed or did not build, and a newline.
    fn summary(&self) -> String {
        let c = self.counts();
        let verdict = if self.success() { "ok" } else { "FAILED" };
        let not_built = if c.not_built > 0 {
            format!("{} did not build; ", c.not_built)
        } else {
            String::new()
        };
        let warnings = match self.warnings.len() {
            0 => String::new(),
            1 => "1 warning; ".to_owned(),
            n => format!("{n} warnings; "),
        };
        format!(
            "test result: {verdict}. {} passed; {} failed; {not_built}{warnings}{} filtered out\n",
            c.passed, c.failed, self.filtered_out
        )
    }
}

/// A test's line of `--format json` (D-1946), with its line break:
/// `{"type":"test","module":…,"name":…,"outcome":"passed"}`, with `failed`
/// for a test that failed or did not build, then `stdout` and `stderr`
/// with what the test wrote there, each left out when it wrote nothing,
/// and `failure` with the text of the failure block. Bytes that are not
/// UTF-8 become U+FFFD.
fn json_line(module: &str, name: &str, outcome: &TestOutcome, chunks: &[Chunk]) -> String {
    use cheby_diag::json_string;
    let (verdict, failure) = match outcome {
        TestOutcome::Passed => ("passed", None),
        TestOutcome::Failed(text) | TestOutcome::NotBuilt(text) => ("failed", Some(text)),
    };
    let mut fields = vec![
        ("module", json_string(module)),
        ("name", json_string(name)),
        ("outcome", json_string(verdict)),
    ];
    for (key, stream) in [("stdout", Stream::Stdout), ("stderr", Stream::Stderr)] {
        let mut bytes = Vec::new();
        for chunk in chunks {
            match chunk {
                Chunk::Write(to, written) if *to == stream => bytes.extend_from_slice(written),
                Chunk::Write(..) | Chunk::Flush => {}
            }
        }
        if !bytes.is_empty() {
            fields.push((key, json_string(&String::from_utf8_lossy(&bytes))));
        }
    }
    if let Some(failure) = failure {
        fields.push(("failure", json_string(failure)));
    }
    cheby_diag::render_json_object("test", &fields)
}

/// `test <module> "<name>" ... ok` or `... FAILED`, without a newline.
fn test_line(module: &str, name: &str, outcome: &TestOutcome) -> String {
    let verdict = match outcome {
        TestOutcome::Passed => "ok",
        TestOutcome::Failed(_) | TestOutcome::NotBuilt(_) => "FAILED",
    };
    format!("test {module} \"{name}\" ... {verdict}")
}

/// `---- <module> "<name>" ----` and the failure's text.
fn failure_block(module: &str, name: &str, text: &str) -> String {
    format!("---- {module} \"{name}\" ----\n{text}")
}

/// [`exists_on`] for `native`.
pub(crate) fn on_native(front: &Frontend, test: &thir::TestDef) -> bool {
    exists_on(front, test, Target::Native)
}

/// Whether `test` exists on `target`: its own targets, which include its
/// module's `@!target`, narrowed by the package's `targets` for a local
/// test (D-190), contain it. A test of the other target alone is not part
/// of the build (§12.6), so it is neither run nor counted as filtered out
/// (D-597).
pub(crate) fn exists_on(front: &Frontend, test: &thir::TestDef, target: Target) -> bool {
    let local = front
        .modules
        .get(test.def.module)
        .is_some_and(|info| info.package == PackageId::LOCAL);
    if local && !front.package_targets.contains(target) {
        return false;
    }
    front
        .set
        .get(test.def.module)
        .and_then(|iface| iface.item(test.def.index))
        .is_none_or(|item| item.targets.contains(target))
}

/// Checks the package at `root` and compiles the tests `options` selects
/// (D-541). Compile errors, including E0053 and constant-evaluation
/// errors from the back end, stop here.
///
/// # Errors
///
/// A tool error if `--module` is not a module path or names no module of
/// the package (D-597), and an [`Error`] for internal
/// failures.
pub fn prepare_test(root: &Path, options: &TestOptions) -> Result<PreparedTests, Error> {
    prepare_test_inner(crate::Origin::Package(root), options, None, false)
}

/// [`prepare_test`] through the build cache, as `cheby test` runs it
/// (D-955, D-965); what it prints and runs is the cacheless build's
/// (D-268).
///
/// # Errors
///
/// As [`prepare_test`].
pub fn prepare_test_cached(
    root: &Path,
    options: &TestOptions,
    cache: &crate::Cache,
) -> Result<PreparedTests, Error> {
    prepare_test_inner(crate::Origin::Package(root), options, Some(cache), false)
}

/// [`prepare_test_cached`] for a host without a test process, such as a
/// browser page (D-2457): the tests are compiled for `js` into one ES
/// module, which [`TestProgram::into_page`] gives. `options.js` is not
/// read, and the failure file is neither read nor written.
///
/// # Errors
///
/// As [`prepare_test`].
pub fn prepare_test_page_cached(
    root: &Path,
    options: &TestOptions,
    cache: &crate::Cache,
) -> Result<PreparedTests, Error> {
    let options = TestOptions {
        js: Some(Host::Node),
        no_failure_file: true,
        prune_failures: false,
        ..options.clone()
    };
    prepare_test_inner(crate::Origin::Package(root), &options, Some(cache), true)
}

/// [`prepare_test_cached`] for a single file (D-1949): the file's own
/// `test` blocks.
///
/// # Errors
///
/// As [`prepare_test`], and an [`Error`] for a file that cannot be read.
pub fn prepare_test_file_cached(
    file: &crate::SingleFile,
    options: &TestOptions,
    cache: &crate::Cache,
) -> Result<PreparedTests, Error> {
    prepare_test_inner(crate::Origin::File(file), options, Some(cache), false)
}

/// `page`: the tests are built as [`prepare_test_page_cached`] builds them.
fn prepare_test_inner(
    origin: crate::Origin<'_>,
    options: &TestOptions,
    cache: Option<&crate::Cache>,
    page: bool,
) -> Result<PreparedTests, Error> {
    // D-1828, D-1975, D-1976: the root package's `cheby.failures` is read
    // before any compile, so a file that does not parse stops the command
    // first. A single file has none, and `--no-failure-file` reads none.
    let failures = match origin {
        crate::Origin::Package(root) if !options.no_failure_file => {
            Some((root, read_failures(root)?))
        }
        crate::Origin::Package(_) | crate::Origin::File(_) => None,
    };
    let failures = failures.as_ref().map(|(root, file)| (*root, file));
    // D-1250: a warm `cheby test` checks only what its build needs; a build
    // that then wants a hit's body starts again with every module checked.
    let once = Once {
        origin,
        options,
        cache,
        failures,
        page,
    };
    match once.prepare(Some(options.reuse_report)) {
        Err(crate::Restart::Again(mark)) => {
            crate::rollback_log(cache, mark);
            once.prepare(None).map_err(crate::Restart::into_error)
        }
        other => other.map_err(crate::Restart::into_error),
    }
}

/// The failure file at `root`, or an empty one when there is none.
///
/// # Errors
///
/// A tool error `cheby.failures:<line>: <message>` for a file that does not
/// parse (D-1975), and one for a file that cannot be read.
fn read_failures(root: &Path) -> Result<FailureFile, Error> {
    match failures::read(root) {
        Ok(file) => Ok(file.unwrap_or_default()),
        Err(failures::ReadError::Parse(error)) => Err(Error::new(error.to_string())),
        Err(failures::ReadError::Io(error)) => Err(Error::new(format!(
            "cannot read {}: {error}",
            failures::FILE_NAME
        ))),
    }
}

/// What [`prepare_test_inner`] prepares, and how.
#[derive(Clone, Copy)]
struct Once<'a> {
    origin: crate::Origin<'a>,
    options: &'a TestOptions,
    cache: Option<&'a crate::Cache>,
    failures: Option<(&'a Path, &'a FailureFile)>,
    /// Built for a page (D-2457).
    page: bool,
}

impl Once<'_> {
    /// One attempt, `warm` as `crate::front_end_family`'s.
    fn prepare(self, warm: Option<bool>) -> Result<PreparedTests, crate::Restart> {
        prepare_test_once(self, warm)
    }
}

/// One attempt of [`prepare_test_inner`], `warm` as
/// `crate::front_end_family`'s.
fn prepare_test_once(once: Once<'_>, warm: Option<bool>) -> Result<PreparedTests, crate::Restart> {
    let Once {
        origin,
        options,
        cache,
        failures,
        page,
    } = once;
    let mark = crate::log_mark(cache);
    let mut out = CheckOutput {
        deny_warnings: options.deny_warnings,
        examples: Examples::wanting(Wanted::Compiling),
        ..CheckOutput::default()
    };
    // A build for `js` emits every module it loads, so it has no warm runs.
    let (family, target, warm) = match options.target() {
        Target::Native => (CommandFamily::Test, None, warm),
        Target::Js => (CommandFamily::Js, Some(Target::Js), None),
    };
    let front = crate::front_end_family(
        origin,
        frontend::Mode::Build,
        family,
        target,
        &mut out,
        cache,
        warm.map(|reuse| (reuse, None, options.profile)),
    )?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok(PreparedTests::CompileFailed(out));
    };
    let scope = match &options.module {
        Some(text) => Some(scope_of(&front, &out.examples, text)?),
        None => None,
    };
    let compiling = compiling(&out.examples, options.target(), || {
        crate::compiling_examples(origin, options.target())
    })?;
    let Selection {
        roots,
        mut tests,
        judged,
        filtered_out,
        every,
    } = select(
        &front,
        (&out.examples, &compiling),
        options.target(),
        scope.as_ref(),
        options.filter.as_deref(),
    );
    let failures = failures
        .map(|(root, file)| failure_state(root, file, &mut tests, &every, scope.as_ref(), options));
    let mut reuse_report = String::new();
    let built = if roots.is_empty() {
        Ok(Code::None)
    } else if page || options.js.is_some() {
        js_code(once, (&front, &out), &roots, &tests)?
    } else {
        let again = warm.map(|_| crate::Restart::Again(mark));
        native_code(&front, &out, roots, options, again)?.map(|(code, report)| {
            reuse_report = report;
            code
        })
    };
    let code = match built {
        Ok(code) => code,
        Err(diagnostics) => {
            crate::report_back_end(&mut out, diagnostics);
            return Ok(PreparedTests::CompileFailed(out));
        }
    };
    Ok(PreparedTests::Ready(Box::new(TestProgram {
        output: out,
        package,
        code,
        tests,
        judged,
        filtered_out,
        // The root package's `[runtime]` stacks (D-660).
        stacks: Stacks {
            main: crate::stack_bytes(front.main_stack),
            fiber: crate::stack_bytes(front.fiber_stack),
        },
        threads: None,
        reuse_report,
        report: ReportStyle::default(),
        seed: options.seed,
        cases: options.default_cases(),
        failures,
    })))
}

/// The code of a native test build and its reuse report. A failed build
/// of a warm run is `again`, which runs it cold.
fn native_code(
    front: &Frontend,
    out: &CheckOutput,
    roots: Vec<TestRoot<'_>>,
    options: &TestOptions,
    again: Option<crate::Restart>,
) -> Result<Result<(Code, String), Vec<Diagnostic>>, crate::Restart> {
    let built = backend::build_reporting(
        front,
        &out.sources,
        Roots::Tests(roots),
        false,
        options.reuse_report,
        options.profile,
    );
    let built = match (built, again) {
        (Err(_), Some(again)) if front.wanted_body() => return Err(again),
        (built, _) => built?,
    };
    Ok(built.map(|built| {
        (
            Code::Native(Box::new(built.jit)),
            built.reuse_report.unwrap_or_default(),
        )
    }))
}

/// The code of a test build on js: one module for a page (D-2457), else
/// the files that `options.js` runs.
fn js_code(
    once: Once<'_>,
    (front, out): (&Frontend, &CheckOutput),
    roots: &[TestRoot<'_>],
    tests: &[Selected],
) -> Result<Result<Code, Vec<Diagnostic>>, Error> {
    let Once {
        origin,
        options,
        cache,
        page,
        ..
    } = once;
    let root = origin.root();
    if page {
        let sessions: Vec<String> = tests
            .iter()
            .map(|test| {
                js::test::session(&test.session(options.seed, options.default_cases())).to_string()
            })
            .collect();
        let built =
            js::test_build::build_page(root, front, out, roots, &sessions, options.profile, cache)?;
        return Ok(built.map(Code::Page));
    }
    let host = options.js.unwrap_or(Host::Node);
    match js::test_build::build(root, front, out, roots, options.profile, cache)? {
        Ok(files) => Ok(Ok(Code::Js(js::test::Program::new(host, files, cache)?))),
        Err(diagnostics) => Ok(Err(diagnostics)),
    }
}

/// The `compile_fail` examples among `examples` that compile after all, as
/// `check`, a second run of the front end, finds them. It runs only when
/// `target` has such an example.
fn compiling(
    examples: &Examples,
    target: Target,
    check: impl FnOnce() -> Result<BTreeSet<ModulePath>, Error>,
) -> Result<BTreeSet<ModulePath>, Error> {
    let failing = |one: &Example| one.run == Run::CompileFail && one.exists_on(target);
    if examples.all.values().any(failing) {
        check()
    } else {
        Ok(BTreeSet::new())
    }
}

/// The module that `--module` names. It is checked like `cheby run`'s module
/// path (D-464, D-597).
fn scope_of(front: &Frontend, examples: &Examples, text: &str) -> Result<ModulePath, Error> {
    let path = parse_module_path(text)
        .ok_or_else(|| Error::new(format!("`{text}` is not a module path")))?;
    let exists = local_modules(front).iter().any(|(module_path, _)| {
        within(module_path, &path) && !examples.all.contains_key(module_path)
    });
    if exists {
        Ok(path)
    } else {
        Err(Error::new(format!(
            "there is no module `{path}` in this package"
        )))
    }
}

/// The tests of a package that `cheby test` selects (D-541).
struct Selection<'f> {
    roots: Vec<TestRoot<'f>>,
    tests: Vec<Selected>,
    judged: Vec<Judged>,
    /// How many tests on the target the filter and `--module` left out.
    filtered_out: usize,
    /// Every local test on any target, for the failure file's orphans
    /// (D-1829, D-1974).
    every: Vec<(String, String)>,
}

/// Selects the local tests on `target` whose module is `scope` or inside
/// it and whose full name contains `filter`, in module order and then in
/// source order (D-541, D-597). A module's examples follow its tests, each
/// with the module's path and the example's name. `compiling` holds the
/// `compile_fail` examples that compile (D-197).
fn select<'f>(
    front: &'f Frontend,
    (examples, compiling): (&Examples, &BTreeSet<ModulePath>),
    target: Target,
    scope: Option<&ModulePath>,
    filter: Option<&str>,
) -> Selection<'f> {
    let mut selection = Selection {
        roots: Vec::new(),
        tests: Vec::new(),
        judged: Vec::new(),
        filtered_out: 0,
        every: Vec::new(),
    };
    let modules = local_modules(front);
    let id_of = |path: &ModulePath| {
        let at = modules
            .binary_search_by(|(other, _)| other.cmp(path))
            .ok()?;
        modules.get(at).map(|(_, id)| *id)
    };
    // Each module, then its examples in source order.
    let mut units: Vec<(&ModulePath, Option<usize>, &ModulePath)> = modules
        .iter()
        .filter(|(path, _)| !examples.all.contains_key(path))
        .map(|(path, _)| (path, None, path))
        .chain(
            examples
                .all
                .iter()
                .map(|(path, one)| (&one.module, Some(one.order), path)),
        )
        .collect();
    units.sort();
    for (path, _, own) in units {
        let example = examples.all.get(own);
        let shown = path.to_string();
        let in_scope = scope.is_none_or(|scope| within(path, scope));
        // A warm hit's tests come from its warm facts (D-1250).
        let module = id_of(own);
        let tests = module.and_then(|module| front.tests_of(module));
        let judged = example.filter(|one| {
            matches!(one.run, Run::NoRun | Run::CompileFail) || tests.is_none_or(<[_]>::is_empty)
        });
        if let Some(one) = judged {
            selection.every.push((shown.clone(), one.name.clone()));
            if !one.exists_on(target) {
                continue;
            }
            if !in_scope || !matches_filter(&shown, &one.name, filter) {
                selection.filtered_out = selection.filtered_out.saturating_add(1);
                continue;
            }
            selection.judged.push(Judged {
                after: selection.tests.len(),
                module: shown,
                name: one.name.clone(),
                outcome: if one.run == Run::CompileFail && compiling.contains(own) {
                    TestOutcome::Failed(COMPILED.to_owned())
                } else {
                    TestOutcome::Passed
                },
            });
            continue;
        }
        for (module, test) in module.into_iter().flat_map(|module| {
            let tests = tests.unwrap_or_default();
            tests.iter().map(move |test| (module, test))
        }) {
            let name =
                example.map_or_else(|| test.name.to_string(), |one| one.test_name(&test.name));
            selection.every.push((shown.clone(), name.clone()));
            if !exists_on(front, test, target) {
                continue;
            }
            if in_scope && matches_filter(&shown, &name, filter) {
                selection.roots.push(TestRoot { module, test });
                selection.tests.push(Selected {
                    module: shown.clone(),
                    name,
                    def: test.def,
                    entries: Vec::new(),
                    should_panic: example.is_some_and(|one| one.run == Run::ShouldPanic),
                });
            } else {
                selection.filtered_out = selection.filtered_out.saturating_add(1);
            }
        }
    }
    selection
}

/// The failure file of a run, read at `root` as `file`, with the
/// selection's sort of its entries (`every` holds every local test on any
/// target), each selected test given its entries (D-1829, D-1830).
fn failure_state(
    root: &Path,
    file: &FailureFile,
    tests: &mut [Selected],
    every: &[(String, String)],
    scope: Option<&ModulePath>,
    options: &TestOptions,
) -> FailureState {
    let kinds = entry_kinds(
        file,
        options.target(),
        tests,
        every,
        scope,
        options.filter.as_deref(),
    );
    give_entries(file, &kinds, tests);
    FailureState {
        root: root.to_path_buf(),
        file: file.clone(),
        kinds,
        prune: options.prune_failures,
    }
}

/// How the run's selection sorts each entry of `file` (D-1829, D-1974,
/// D-1992, D-2047): an entry whose header's full name the filter and
/// `--module` (`scope`) select is the entry of the selected test of that
/// name, an orphan when no local test of that name exists on any target
/// (`every`), and untouched when the test exists but `target` leaves it
/// out. An entry outside the filter or `--module` and one of the other
/// target are untouched (D-1835). An entry of `target` is judged as an entry
/// with no target: std follows the world choices of either, and finds one
/// whose token names the other target stale.
fn entry_kinds(
    file: &FailureFile,
    target: Target,
    tests: &[Selected],
    every: &[(String, String)],
    scope: Option<&ModulePath>,
    filter: Option<&str>,
) -> Vec<failures::EntryKind> {
    file.entries
        .iter()
        .map(|entry| {
            let header = &entry.header;
            let other = match target {
                Target::Native => failures::EntryTarget::Js,
                Target::Js => failures::EntryTarget::Native,
            };
            if header.target == Some(other) {
                return failures::EntryKind::Untouched;
            }
            let in_scope = scope.is_none_or(|scope| {
                parse_module_path(&header.module).is_some_and(|path| within(&path, scope))
            });
            if !in_scope || !matches_filter(&header.module, &header.name, filter) {
                return failures::EntryKind::Untouched;
            }
            let named = |module: &str, name: &str| module == header.module && name == header.name;
            if let Some(index) = tests
                .iter()
                .position(|test| named(&test.module, &test.name))
            {
                return failures::EntryKind::Selected(index);
            }
            if every.iter().any(|(module, name)| named(module, name)) {
                failures::EntryKind::Untouched
            } else {
                failures::EntryKind::Orphan
            }
        })
        .collect()
}

/// Gives each selected test the entries of `file` that `kinds` sorts to
/// it, in the file's order (D-1830).
fn give_entries(file: &FailureFile, kinds: &[failures::EntryKind], tests: &mut [Selected]) {
    for (index, (entry, kind)) in file.entries.iter().zip(kinds).enumerate() {
        let failures::EntryKind::Selected(test) = *kind else {
            continue;
        };
        if let Some(test) = tests.get_mut(test) {
            test.entries.push(SessionEntry {
                index,
                property: entry.header.number,
                token: entry.token.clone(),
            });
        }
    }
}

impl TestProgram {
    /// The warnings of the build, to print before the tests run.
    #[must_use]
    pub const fn output(&self) -> &CheckOutput {
        &self.output
    }

    /// The reuse report of `--reuse-report` (D-717), to print to standard
    /// error after the warnings and before any test runs; empty without the
    /// flag or when no test is selected.
    #[must_use]
    pub fn reuse_report(&self) -> &str {
        &self.reuse_report
    }

    /// Runs the tests on at most `threads` worker threads, and so at most
    /// that many at once, instead of the count `CHEBY_THREADS` sets
    /// (D-658): for in-process hosts, such as tests, which must not set the
    /// variable (`RuntimeConfig::threads`).
    pub const fn set_threads(&mut self, threads: usize) {
        self.threads = Some(threads);
    }

    /// Sets how the results are written; the text report of D-541 with
    /// every test is the default (D-1946).
    pub const fn set_report(&mut self, report: ReportStyle) {
        self.report = report;
    }

    /// The tests of a program that [`prepare_test_page_cached`] built,
    /// for the page to run (D-2457). Another program gives no bundle.
    #[must_use]
    pub fn into_page(self) -> PageTests {
        let page = |module: &str, name: &str, should_panic| PageTest {
            module: module.to_owned(),
            name: name.to_owned(),
            should_panic,
        };
        PageTests {
            program: match self.code {
                Code::Page(bundle) => Some(bundle),
                Code::None | Code::Native(_) | Code::Js(_) => None,
            },
            tests: self
                .tests
                .iter()
                .map(|test| page(&test.module, &test.name, test.should_panic))
                .collect(),
            judged: self
                .judged
                .iter()
                .map(|one| {
                    let failure = match &one.outcome {
                        TestOutcome::Passed => None,
                        TestOutcome::Failed(text) | TestOutcome::NotBuilt(text) => {
                            Some(text.clone())
                        }
                    };
                    (one.after, page(&one.module, &one.name, false), failure)
                })
                .collect(),
            filtered_out: self.filtered_out,
            output: self.output,
        }
    }

    /// Runs the tests, several at once (D-723), and writes the report of
    /// D-541 in source order as they finish: each test's captured output,
    /// standard output's chunks to `out` and standard error's to `err`, in
    /// the order the test wrote them, then its line to `out`; then the
    /// failure blocks and the summary to `out`. `out` and `err` should be
    /// the process's standard output and error, so that the replay has
    /// the bytes and the buffering of the tests' own writes (ADR-0062).
    ///
    /// A failed write to `out` or `err` ends the run at once: the runtime
    /// is halted, nothing more is written, and the report says
    /// `terminated` (D-306, D-783, D-834), as it
    /// does after a termination of a test on the thread backend, whose
    /// writes are not captured.
    ///
    /// # Errors
    ///
    /// An [`Error`] if the runtime cannot start (D-658) or cannot run a
    /// test.
    pub fn run(self, out: &mut dyn Write, err: &mut dyn Write) -> Result<TestReport, Error> {
        self.run_with(out, err, &mut Hooks::default())
    }

    /// [`TestProgram::run`] with the runner's test hooks.
    fn run_with(
        self,
        out: &mut dyn Write,
        err: &mut dyn Write,
        hooks: &mut Hooks,
    ) -> Result<TestReport, Error> {
        // D-1067 (S3, D-1206): the run's temporary
        // root, given to the runtime before any test runs and removed with
        // what the tests left when it drops, after the runtime, on every
        // path; without it, scratch directories use the host's directory.
        let _temp_root = cheby_runtime::file::TestRoot::create().ok();
        let mut report = TestReport {
            filtered_out: self.filtered_out,
            ..TestReport::default()
        };
        let mut printed = false;
        let sessions: Vec<SessionInit> = self
            .tests
            .iter()
            .map(|test| test.session(self.seed, self.cases))
            .collect();
        let mut outcomes = Vec::new();
        let style = self.report;
        let mut write_one = |module: &str, name: &str, outcome: TestOutcome, chunks: Vec<Chunk>| {
            let passed = matches!(outcome, TestOutcome::Passed);
            if !(passed && style.failures_only) {
                if style.json {
                    let line = json_line(module, name, &outcome, &chunks);
                    out.write_all(line.as_bytes())?;
                } else {
                    replay(chunks, out, err)?;
                    let line = test_line(module, name, &outcome);
                    out.write_all(format!("{line}\n").as_bytes())?;
                }
                printed = true;
            }
            push_result(&mut report, module, name, outcome);
            Ok::<(), std::io::Error>(())
        };
        // The examples that do not run are written at their places among
        // the tests (D-197).
        let mut judged = self.judged.iter().peekable();
        let mut sink = |test: &Selected, outcome: TestOutcome, chunks: Vec<Chunk>| {
            while let Some(one) = judged.next_if(|one| one.after <= outcomes.len()) {
                write_one(&one.module, &one.name, one.outcome.clone(), Vec::new())?;
            }
            let outcome = if test.should_panic {
                expecting_panic(outcome)
            } else {
                outcome
            };
            outcomes.push(match outcome {
                TestOutcome::Passed => RunOutcome::Passed,
                TestOutcome::Failed(_) => RunOutcome::Failed,
                TestOutcome::NotBuilt(_) => RunOutcome::NotRun,
            });
            write_one(&test.module, &test.name, outcome, chunks)
        };
        let started = Instant::now();
        let results = match &self.code {
            Code::None => {
                // D-658: a wrong `CHEBY_THREADS` is an error here too.
                self.run_native(None, sessions, hooks, &mut sink)?
            }
            Code::Native(jit) => self.run_native(Some(jit), sessions, hooks, &mut sink)?,
            Code::Page(_) => {
                return Err(Error::new("the tests of a page run on the page".to_owned()));
            }
            Code::Js(program) => {
                let modules = module_sizes(self.tests.iter().map(|test| test.module.as_str()));
                let job = js::test::Job {
                    package: &self.package,
                    sessions: &sessions,
                    modules: &modules,
                    hosts: rayon::current_num_threads(),
                };
                let mut sink = |index: usize, outcome: TestOutcome, chunks: Vec<Chunk>| match self
                    .tests
                    .get(index)
                {
                    Some(test) => sink(test, outcome, chunks),
                    None => Ok(()),
                };
                match program.run(&job, &mut sink)? {
                    js::test::End::Done(results) => Some(results),
                    js::test::End::WriteFailed => None,
                }
            }
        };
        let rest = judged
            .try_for_each(|one| write_one(&one.module, &one.name, one.outcome.clone(), Vec::new()));
        report.run_time = started.elapsed();
        let Some(results) = results.filter(|_| rest.is_ok()) else {
            // D-783, D-834: the run stops at once and prints nothing more;
            // `cheby test` exits with 1.
            report.terminated = true;
            return Ok(report);
        };
        let tail = if self.report.json {
            out.write_all(report.json_summary().as_bytes())
                .and_then(|()| out.flush())
        } else {
            write_tail(&report, printed, out)
        };
        if tail.is_err() {
            // D-1985: a terminated run writes no failure file and no notes.
            report.terminated = true;
            return Ok(report);
        }
        if let Some(state) = &self.failures {
            report.notes = settle_failures(state, &self.tests, &outcomes, results);
        }
        Ok(report)
    }

    /// Runs the tests of `jit` on a runtime of their own and gives what
    /// their sessions recorded, or `None` when the run stopped early.
    fn run_native(
        &self,
        jit: Option<&Jit>,
        sessions: Vec<SessionInit>,
        hooks: &mut Hooks,
        sink: &mut Sink<'_, Selected>,
    ) -> Result<Option<Vec<SessionResults>>, Error> {
        // `env::program_name()` is the package name, as under `cheby run`
        // (D-369, D-578).
        let runtime = test_runtime(&self.package, self.stacks, self.threads)?;
        // D-1830: a session for each selected test, which the host takes
        // back after the run, when every test's group is torn down.
        let sessions: Vec<Arc<Session>> = sessions
            .into_iter()
            .map(|session| Arc::new(Session::new(session)))
            .collect();
        if let Some(jit) = jit {
            let mut runner = Runner {
                jit,
                runtime: runtime.as_ref(),
                stacks: self.stacks,
                capture: true,
                limit: usize::MAX,
                sessions: &sessions,
                hooks,
            };
            match runner.run(&self.tests, |test| test.def, sink) {
                Ok(RunEnd::Done) => {}
                Ok(RunEnd::Exited { .. } | RunEnd::WriteFailed) => {
                    // The halt freezes the tests still running and is
                    // completed while `jit` is still alive.
                    complete_halt(runtime);
                    return Ok(None);
                }
                Err(error) => {
                    complete_halt(runtime);
                    return Err(error);
                }
            }
        }
        if let Some(runtime) = runtime {
            runtime.shutdown();
        }
        Ok(Some(
            sessions.iter().map(|session| session.take()).collect(),
        ))
    }
}

/// How many tests stand next to each other for each module.
fn module_sizes<'a>(modules: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut sizes: Vec<usize> = Vec::new();
    let mut open: Option<&str> = None;
    for module in modules {
        match sizes.last_mut().filter(|_| open == Some(module)) {
            Some(size) => *size = size.saturating_add(1),
            None => sizes.push(1),
        }
        open = Some(module);
    }
    sizes
}

/// Judges the entries of the failure file of `state` after a run that no
/// termination ended, from each selected test's outcome and what its session
/// gave back, writes the file when the run changed it, and returns the notes:
/// one per stale entry, in the file's order, naming its header and its token,
/// then one for a write that failed (D-1829, D-1973, D-1974, D-1975, D-2004).
fn settle_failures(
    state: &FailureState,
    tests: &[Selected],
    outcomes: &[RunOutcome],
    results: Vec<SessionResults>,
) -> Vec<String> {
    let runs: Vec<TestRun> = tests
        .iter()
        .zip(results)
        .enumerate()
        .map(|(index, (test, results))| TestRun {
            module: test.module.clone(),
            name: test.name.clone(),
            outcome: outcomes.get(index).copied().unwrap_or(RunOutcome::NotRun),
            results: Some(results),
        })
        .collect();
    let judgement = failures::judge_entries(&state.file, &state.kinds, &runs, state.prune);
    let mut notes: Vec<String> = judgement
        .stale
        .iter()
        .filter_map(|&index| state.file.entries.get(index))
        .map(|entry| {
            format!(
                "note: stale entry in {}: {} replay: {}\n",
                failures::FILE_NAME,
                entry.header.render(),
                entry.token
            )
        })
        .collect();
    if !judgement.changes.is_empty()
        && let Err(error) = failures::write(&state.root, &judgement.changes)
    {
        notes.push(format!(
            "note: cannot write {}: {}\n",
            failures::FILE_NAME,
            write_error_text(&error)
        ));
    }
    notes
}

/// The `<error>` of `note: cannot write cheby.failures: <error>` (D-1975,
/// D-2004): the I/O error's text, or `line <N>: <message>` for a re-read
/// that does not parse.
fn write_error_text(error: &failures::WriteError) -> String {
    match error {
        failures::WriteError::Write(error)
        | failures::WriteError::Reread(failures::ReadError::Io(error)) => error.to_string(),
        failures::WriteError::Reread(failures::ReadError::Parse(error)) => {
            format!("line {}: {}", error.line, error.message)
        }
    }
}

/// Writes a test's captured output to the streams it was written to, in
/// write order, and flushes standard output where the test flushed it, so
/// the bytes and their buffering are those of a run without the capture
/// (D-723, ADR-0062).
fn replay(chunks: Vec<Chunk>, out: &mut dyn Write, err: &mut dyn Write) -> std::io::Result<()> {
    for chunk in chunks {
        match chunk {
            Chunk::Write(Stream::Stdout, bytes) => out.write_all(&bytes)?,
            Chunk::Write(Stream::Stderr, bytes) => err.write_all(&bytes)?,
            Chunk::Flush => out.flush()?,
        }
    }
    Ok(())
}

/// Writes the failure blocks, each after an empty line, then the summary,
/// after an empty line when a test line was `printed` (D-541, D-598), and
/// flushes `out`.
fn write_tail(report: &TestReport, printed: bool, out: &mut dyn Write) -> std::io::Result<()> {
    for module in &report.modules {
        for test in &module.tests {
            if let TestOutcome::Failed(text) = &test.outcome {
                let block = failure_block(&module.path, &test.name, text);
                out.write_all(format!("\n{block}").as_bytes())?;
            }
        }
    }
    let summary = report.summary();
    let summary = if printed {
        format!("\n{summary}")
    } else {
        summary
    };
    out.write_all(summary.as_bytes())?;
    out.flush()
}

/// Appends a result to the report, opening a new module when it changes.
fn push_result(report: &mut TestReport, module: &str, name: &str, outcome: TestOutcome) {
    let result = TestResult {
        name: name.to_owned(),
        outcome,
    };
    match report.modules.last_mut() {
        Some(last) if last.path == module => last.tests.push(result),
        _ => report.modules.push(ModuleTests {
            path: module.to_owned(),
            not_built: None,
            tests: vec![result],
        }),
    }
}

/// The package's own modules, sorted by module path.
fn local_modules(front: &Frontend) -> Vec<(ModulePath, ModuleId)> {
    let mut modules: Vec<(ModulePath, ModuleId)> = front
        .modules
        .iter()
        .filter(|(_, info)| info.package == PackageId::LOCAL)
        .map(|(id, info)| (info.path.clone(), id))
        .collect();
    modules.sort();
    modules
}

/// Whether `path` is `scope` or one of its submodules.
fn within(path: &ModulePath, scope: &ModulePath) -> bool {
    path.segments().starts_with(scope.segments())
}

/// Whether the full name `<module> "<name>"` contains `filter`.
fn matches_filter(module: &str, name: &str, filter: Option<&str>) -> bool {
    filter.is_none_or(|filter| format!("{module} \"{name}\"").contains(filter))
}

/// The runtime a test run's tests run on (D-690), with `package` as the
/// program name (D-369, D-578), `stacks.fiber` as the default stack of
/// the fibers the tests spawn (D-660) and `threads` workers (`None` reads
/// `CHEBY_THREADS`, D-658), or `None` where fibers are not supported
/// (D-714): the tests then run on the thread backend, with the program
/// name set for isolated entries.
///
/// # Errors
///
/// An [`Error`] with D-658's message for an invalid `CHEBY_THREADS`, or if
/// the runtime's threads cannot start.
fn test_runtime(
    package: &str,
    stacks: Stacks,
    threads: Option<usize>,
) -> Result<Option<Runtime>, Error> {
    let config = RuntimeConfig {
        program_name: package.to_owned(),
        fiber_stack: stacks.fiber,
        threads,
        ..RuntimeConfig::default()
    };
    match Runtime::new(&config) {
        Ok(runtime) => Ok(Some(runtime)),
        Err(RuntimeError::Unsupported) => {
            cheby_runtime::entry::set_program(Vec::new(), package.to_owned());
            Ok(None)
        }
        Err(error) => Err(Error::new(error.to_string())),
    }
}

/// D-306's status, which a termination that a teardown met carries.
const WRITE_FAILURE_STATUS: i32 = 1;

/// How a run of tests ended.
#[derive(Debug)]
enum RunEnd {
    /// Every test ran and was handed to the sink.
    Done,
    /// A write that has no `Result` failed while test `index` or one of
    /// its fibers ran (an uncaptured test: the std self-test, or the thread
    /// backend), and the program ended with `status` (D-306, D-709): the
    /// runtime's halt has started, and the run stops (D-783). The caller
    /// completes the halt while the `Jit` lives.
    Exited { index: usize, status: i32 },
    /// The sink could not write a test's output or line
    /// (D-834): the run stops. The caller halts
    /// the runtime while the `Jit` lives.
    WriteFailed,
}

/// Where the runner hands each test, in source order, with its outcome
/// and its captured output; an error stops the run
/// ([`RunEnd::WriteFailed`]).
type Sink<'s, T> = dyn FnMut(&T, TestOutcome, Vec<Chunk>) -> std::io::Result<()> + 's;

/// The runner's test hooks. The default does nothing; only this crate's
/// tests set them.
#[derive(Default)]
struct Hooks {
    /// Refuses the start of the test at this index, as if no stack could
    /// be taken for it, whenever it returns true
    /// (D-836).
    refuse: Option<Box<dyn FnMut(usize) -> bool>>,
    /// When set, a line per step of the runner, in order: `started <index>
    /// bound <k> running <n>`, `refused <index> running <n>` and `ended
    /// <index>`.
    log: Option<Vec<String>>,
    /// When set, each judged test's index and accounting domain, in the
    /// order the tests ended.
    domains: Option<Vec<(usize, Arc<Domain>)>>,
    /// When set, called with a test's index as soon as the host receives
    /// that test's end, before its group is torn down.
    ended: Option<Box<dyn FnMut(usize)>>,
}

impl Hooks {
    /// Whether the start of test `index` is refused.
    fn refuses(&mut self, index: usize) -> bool {
        self.refuse.as_mut().is_some_and(|refuse| refuse(index))
    }

    /// Logs a step, when the log is set.
    fn note(&mut self, line: impl FnOnce() -> String) {
        if let Some(log) = &mut self.log {
            log.push(line());
        }
    }

    /// Tells the hook that test `index` has ended, when it is set.
    fn end(&mut self, index: usize) {
        if let Some(ended) = &mut self.ended {
            ended(index);
        }
    }
}

/// Runs the tests of one JIT batch as root fibers of one runtime: at most
/// `limit` at once, and at most as many as the runtime has threads when
/// each test starts (§13.6, D-723), each in a group and an accounting
/// domain of its own (D-691, D-799). One host thread, the caller's, starts
/// the tests and waits for any of them on one channel (no polling). In the
/// order the tests end, it tears each one's group down (D-782) and judges
/// it on its own domain (D-771, D-786); then, in source order, as soon as
/// the next test has ended, it hands the test to the sink with its
/// captured output (D-598, ADR-0062). Without a runtime (D-714) the tests
/// run one after another on the thread backend, uncaptured.
struct Runner<'a, 'h> {
    jit: &'a Jit,
    runtime: Option<&'a Runtime>,
    stacks: Stacks,
    /// Whether each test's output is captured (`cheby test`), or written
    /// to the real streams as it runs (the std self-test,
    /// D-837).
    capture: bool,
    /// At most this many tests at once: 1 for the std self-test.
    limit: usize,
    /// The session of each test, by index (D-1830, D-1983).
    sessions: &'a [Arc<Session>],
    hooks: &'h mut Hooks,
}

/// Where one test stands in a run.
enum Slot {
    /// Not started yet.
    Waiting,
    /// Started, not ended.
    Running(Started),
    /// Ended and judged, waiting for its turn to be written.
    Finished(TestOutcome, Vec<Chunk>),
    /// Handed to the sink.
    Written,
}

/// What the host keeps of a running test.
struct Started {
    /// The test's group: its detached fibers, and its capture (D-799).
    group: Arc<DetachedGroup>,
    /// The test's own accounting domain, which its fibers inherit (D-691).
    domain: Arc<Domain>,
    capture: Option<Arc<Capture>>,
}

/// How an ended test ended for the run.
enum Ended {
    /// It was judged; its captured output.
    Test(TestOutcome, Vec<Chunk>),
    /// A termination ended the program with this status (D-709).
    Exited(i32),
}

/// The objects of a domain that were live before a test ran: none for a
/// test's own domain.
#[derive(Clone, Copy)]
struct Base {
    objects: i64,
    kinds: [i64; RUNTIME_KINDS],
}

impl Base {
    /// A domain of the test's own, which held nothing before it.
    const NONE: Self = Self {
        objects: 0,
        kinds: [0; RUNTIME_KINDS],
    };

    /// What `domain` holds now.
    fn of(domain: &Domain) -> Self {
        Self {
            objects: domain.live_objects(),
            kinds: domain.live_kinds(),
        }
    }
}

impl Runner<'_, '_> {
    /// Runs `tests` (their definitions by `def_of`) and hands each to
    /// `sink` in order.
    ///
    /// # Errors
    ///
    /// An [`Error`] if a test cannot be looked up, started or waited for;
    /// the caller then halts the runtime while the `Jit` lives.
    fn run<T>(
        &mut self,
        tests: &[T],
        def_of: impl Fn(&T) -> DefId,
        sink: &mut Sink<'_, T>,
    ) -> Result<RunEnd, Error> {
        match self.runtime {
            Some(runtime) => self.run_on(runtime, tests, def_of, sink),
            None => self.run_isolated(tests, def_of, sink),
        }
    }

    /// The thread backend (D-714): one test after another, each on an
    /// entry thread of its own, uncaptured, judged on the JIT's domain by
    /// what it left there.
    fn run_isolated<T>(
        &self,
        tests: &[T],
        def_of: impl Fn(&T) -> DefId,
        sink: &mut Sink<'_, T>,
    ) -> Result<RunEnd, Error> {
        let domain = self.jit.domain();
        for (index, test) in tests.iter().enumerate() {
            let base = Base::of(&domain);
            let entry = self.jit.entry(EntryKind::Test(def_of(test)))?;
            let outcome = match entry.run(&self.config(&domain, index))? {
                // A write failed (D-306, D-709), or the test called
                // `process::exit` (D-1023): the entry thread is parked for
                // good, so the JIT's code it may run is kept (leaked) for
                // the rest of the process. An exit fails only this test.
                EntryOutcome::Exited(status) => {
                    std::mem::forget(self.jit.code_token());
                    match cheby_runtime::process::take_test_exit() {
                        Some(exited) => {
                            TestOutcome::Failed(cheby_runtime::process::test_exit_report(exited))
                        }
                        None => return Ok(RunEnd::Exited { index, status }),
                    }
                }
                outcome => judge(outcome, &domain, base, false)?,
            };
            if sink(test, outcome, Vec::new()).is_err() {
                return Ok(RunEnd::WriteFailed);
            }
        }
        Ok(RunEnd::Done)
    }

    /// The runtime: the tests as root fibers, several at once.
    fn run_on<T>(
        &mut self,
        runtime: &Runtime,
        tests: &[T],
        def_of: impl Fn(&T) -> DefId,
        sink: &mut Sink<'_, T>,
    ) -> Result<RunEnd, Error> {
        // Every entry is looked up before the first test starts, so that a
        // missing one stops the run with no test running.
        let entries = tests
            .iter()
            .map(|test| self.jit.entry(EntryKind::Test(def_of(test))))
            .collect::<Result<Vec<Entry<'_>>, JitError>>()?;
        let (done, ends) = mpsc::channel();
        let mut slots: Vec<Slot> = tests.iter().map(|_| Slot::Waiting).collect();
        let mut next_start: usize = 0;
        let mut next_write: usize = 0;
        let mut running: usize = 0;
        loop {
            // Start tests while fewer run than the bound, read at each
            // start: the runtime's threads now, which a test may change
            // (§13.6, D-835).
            while let Some(&entry) = entries.get(next_start) {
                let bound = runtime.threads().min(self.limit).max(1);
                if running >= bound {
                    break;
                }
                let index = next_start;
                match self.start(runtime, entry, index, &done) {
                    Ok(started) => {
                        self.hooks
                            .note(|| format!("started {index} bound {bound} running {running}"));
                        put(&mut slots, index, Slot::Running(started));
                        running = running.saturating_add(1);
                    }
                    // D-836: no stack for the
                    // test's root while other tests run, whose stacks come
                    // back when they end: wait for one, then start this
                    // test again. With none running, the test fails with
                    // the runtime's text.
                    Err(JitError::Runtime(RuntimeError::Stack(error))) => {
                        self.hooks
                            .note(|| format!("refused {index} running {running}"));
                        if running > 0 {
                            break;
                        }
                        let text = format!("{}\n", RuntimeError::Stack(error));
                        put(
                            &mut slots,
                            index,
                            Slot::Finished(TestOutcome::Failed(text), Vec::new()),
                        );
                    }
                    Err(error) => return Err(error.into()),
                }
                next_start = next_start.saturating_add(1);
            }
            // In source order, every test whose turn has come and that has
            // ended (D-598, ADR-0062).
            while let Some(slot) = slots.get_mut(next_write) {
                if !matches!(slot, Slot::Finished(..)) {
                    break;
                }
                let taken = std::mem::replace(slot, Slot::Written);
                let Slot::Finished(outcome, chunks) = taken else {
                    break;
                };
                let Some(test) = tests.get(next_write) else {
                    break;
                };
                if sink(test, outcome, chunks).is_err() {
                    return Ok(RunEnd::WriteFailed);
                }
                next_write = next_write.saturating_add(1);
            }
            // With none running, every test has started (the loop above
            // starts one whenever none runs) and has been written.
            if running == 0 {
                return Ok(RunEnd::Done);
            }
            // Any running test's end, each reported once (T4r's `RootDone`).
            // The host holds a sender, so the channel stays open.
            let Ok((index, result)) = ends.recv() else {
                return Err(Ice::new("the channel of the tests' ends closed").into());
            };
            running = running.saturating_sub(1);
            self.hooks.note(|| format!("ended {index}"));
            self.hooks.end(index);
            let ended = slots
                .get_mut(index)
                .map(|slot| std::mem::replace(slot, Slot::Written));
            let Some(Slot::Running(started)) = ended else {
                return Err(Ice::new("a test that was not running reported its end").into());
            };
            match self.finish(runtime, index, started, result)? {
                Ended::Test(outcome, chunks) => {
                    put(&mut slots, index, Slot::Finished(outcome, chunks));
                }
                Ended::Exited(status) => return Ok(RunEnd::Exited { index, status }),
            }
        }
    }

    /// Starts test `index`'s root fiber in a new group, with a new capture
    /// when the run captures, charging a new domain, reporting its end on
    /// `done` with its index.
    fn start(
        &mut self,
        runtime: &Runtime,
        entry: Entry<'_>,
        index: usize,
        done: &RootDone,
    ) -> Result<Started, JitError> {
        if self.hooks.refuses(index) {
            let refused = StackError::OutOfMemory {
                bytes: self.stacks.main,
            };
            return Err(JitError::Runtime(RuntimeError::Stack(refused)));
        }
        let domain = Domain::new();
        let capture = self.capture.then(Capture::new);
        // D-1830: the test's properties read and write its session through
        // its group.
        let group = DetachedGroup::for_test(capture.clone(), self.sessions.get(index).cloned());
        let config = self.config(&domain, index);
        entry.start_root_notify(runtime, &config, &group, index, done.clone())?;
        Ok(Started {
            group,
            domain,
            capture,
        })
    }

    /// The configuration of test `index`'s entry, charging `domain`: a
    /// stack as large as the root fiber that runs `main` (D-125, D-596),
    /// the manifest's `main-stack` (D-660), so a test behaves like the same
    /// code run from `main`, and the test's session, which an isolated
    /// entry of the thread backend reads (D-1830).
    fn config(&self, domain: &Arc<Domain>, index: usize) -> EntryConfig {
        EntryConfig {
            stack_size: self.stacks.main,
            domain: Arc::clone(domain),
            session: self.sessions.get(index).cloned(),
            ..EntryConfig::new(EntryMode::Test)
        }
    }

    /// Ends test `index`, whose root reported `result`: tears its group
    /// down, in every build, before its objects are counted (§13.6, D-723,
    /// D-782), judges it on its own domain, and takes its captured output.
    /// A test's fibers run no user code after the teardown (ADR-0029), and
    /// a fiber the teardown skipped only unwinds, so nothing reaches the
    /// capture after this; its releases charge the test's own domain,
    /// which no other test's check reads (D-833).
    fn finish(
        &mut self,
        runtime: &Runtime,
        index: usize,
        started: Started,
        result: Result<EntryOutcome, RuntimeError>,
    ) -> Result<Ended, Error> {
        let outcome = match result {
            Ok(EntryOutcome::Exited(status)) => return Ok(Ended::Exited(status)),
            Ok(outcome) => outcome,
            Err(error) => return Err(Error::new(error.to_string())),
        };
        let teardown = runtime.teardown(&started.group);
        if teardown.halted {
            // An uncaptured detached fiber's write failed meanwhile: the
            // halt has started, so nothing of the runtime is touched any
            // more, the test's result included.
            return Ok(Ended::Exited(WRITE_FAILURE_STATUS));
        }
        // D-771: the system allocator refused a request of the test's
        // domain, so an update it stopped may have leaked what the test did
        // not leak; D-786: the teardown skipped a fiber waiting on the
        // blocking pool or blocked inline, which holds its objects. Either
        // way the test's check is skipped and counted, and only this
        // test's (D-833).
        let skip = teardown.skipped > 0 || started.domain.system_refused();
        let outcome = judge(outcome, &started.domain, Base::NONE, skip)?;
        if let Some(domains) = &mut self.hooks.domains {
            domains.push((index, Arc::clone(&started.domain)));
        }
        let chunks = started.capture.map_or_default(|capture| capture.take());
        Ok(Ended::Test(outcome, chunks))
    }
}

/// Sets `slots[index]`.
fn put(slots: &mut [Slot], index: usize, slot: Slot) {
    if let Some(place) = slots.get_mut(index) {
        *place = slot;
    }
}

/// The failure block of a test that panicked with `report` (D-598,
/// D-701): the report as printed, or, for a failing property, its message
/// alone, with no `panicked at` line, then the backtrace of the reported
/// run when it has one (D-1825, D-1979, D-1986).
fn panic_text(report: &cheby_runtime::panic::PanicReport) -> String {
    if report.kind == cheby_runtime::abi::PanicKind::Property {
        property_block(&report.message, report.backtrace())
    } else {
        report.to_string()
    }
}

/// A failing property's block: `message`, a line ending, then
/// `backtrace`, whose lines end in line endings (D-1825, D-1979).
fn property_block(message: &str, backtrace: Option<&str>) -> String {
    format!("{message}\n{}", backtrace.unwrap_or_default())
}

/// How a test whose entry did not end the program ended: from `outcome`
/// and, for a passing test whose check is not `skip`ped, the objects of
/// `domain` still live above `base` (D-458, D-541).
///
/// # Errors
///
/// An [`Error`] for an entry that returned neither `Nil` nor a `String`,
/// or that ended the program (`Exited`, which callers handle first).
fn judge(
    outcome: EntryOutcome,
    domain: &Arc<Domain>,
    base: Base,
    skip: bool,
) -> Result<TestOutcome, Error> {
    // A test thunk returns the static `Nil` when the test passed, and the
    // text of the `Err` it returned as an owned `String` otherwise
    // (D-529, D-595). Whether it panicked comes from the entry's catch
    // point, which reads the fiber's unwind record (D-699), never from the
    // word: under the flag backend an unwound thunk returns 0.
    Ok(match outcome {
        // The captured report goes into the failure block (D-701). As in
        // M1, a failing test gets no leak check. A failing property's block
        // is its report alone (D-1825, D-1979).
        EntryOutcome::Panicked(report) => TestOutcome::Failed(panic_text(&report)),
        // The test's domain deadlocked (D-857): the runtime cancelled its
        // root scope, so its fibers unwound, and `finish` tore its group
        // down as at every test's end. The report is the failure block,
        // and a failing test gets no leak check (D-859, D-541).
        EntryOutcome::Deadlocked(report) => TestOutcome::Failed(report),
        EntryOutcome::Returned(word) if word == cheby_runtime::values::nil() && skip => {
            domain.stats().skip_leak_check();
            TestOutcome::Passed
        }
        EntryOutcome::Returned(word) if word == cheby_runtime::values::nil() => {
            // D-541: a passing test must leave its domain as it found it,
            // or fail with D-458's message and, when runtime kinds are
            // among the leaked objects, D-711's line (D-784).
            let leaked = domain.live_objects().saturating_sub(base.objects);
            match cheby_runtime::entry::leak_report(leaked.max(0)) {
                Some(message) => {
                    let mut kinds = domain.live_kinds();
                    for (kind, before) in kinds.iter_mut().zip(base.kinds) {
                        *kind = kind.saturating_sub(before);
                    }
                    match cheby_runtime::alloc::leaked_kinds_line(kinds, leaked) {
                        Some(line) => TestOutcome::Failed(format!("{message}{line}\n")),
                        None => TestOutcome::Failed(message),
                    }
                }
                None => TestOutcome::Passed,
            }
        }
        EntryOutcome::Returned(word) => {
            // SAFETY: a test thunk that did not return `Nil` returned an
            // owned, live `String` object of the `Jit`, which is alive here.
            let text = unsafe { cheby_runtime::string::to_rust_string(word) }.ok_or_else(|| {
                Error::from(Ice::new(
                    "a test entry returned neither `Nil` nor a `String`",
                ))
            })?;
            cheby_runtime::alloc::with_domain(Arc::clone(domain), || {
                // SAFETY: `word` is the owned reference the thunk returned;
                // it is released once, in the domain it was allocated in.
                unsafe { cheby_runtime::rc::drop(word) };
            });
            TestOutcome::Failed(format!("{text}\n"))
        }
        EntryOutcome::Exited(_) => {
            return Err(Ice::new("a test that ended the program was judged").into());
        }
    })
}

/// Completes the halt that a termination started (D-709), or halts a run
/// that stops early (a failed write of the report or of captured output,
/// D-834, or an internal error): every thread of
/// `runtime` is joined and its fibers, the running tests' included, stay
/// frozen. The caller keeps the `Jit` alive until this returns and drops
/// no value of the runtime (D-073, D-708).
fn complete_halt(runtime: Option<Runtime>) {
    if let Some(runtime) = runtime {
        runtime.halt();
    }
}

/// The package name of the std self-test's synthetic package.
const STD_TEST_PACKAGE: &str = "std_self_test";

/// Tests the standard library itself (H3, D-479, D-542): checks every
/// shipped std module with its `test` blocks, then builds and runs the
/// tests whose full name `std::<module> "<name>"` contains `filter`, one
/// JIT batch per module. A module whose batch does not build has each of
/// its tests built alone. Modules and tests that do not build are counted
/// and reported with their codes, and the other modules still run. A
/// warning in any std module, whatever `filter` selects, fails the run
/// (D-1955).
///
/// The tests' own output goes to standard output as they run; the report
/// is returned for [`TestReport::render`].
///
/// # Errors
///
/// An [`Error`] for internal failures that stop the whole run, such as a
/// std file that does not parse.
pub fn test_std(filter: Option<&str>) -> Result<TestReport, Error> {
    test_std_in(filter, cheby_mir::Profile::Debug, 0, None)
}

/// [`test_std`] with std's tests built in `profile`: `cargo xtask test-std
/// --release` runs them on std's release code, inlined across std's
/// modules (design T8, T9), the oracle of the release inliner. Each test's
/// properties run with `seed`, which `cargo xtask test-std --seed` sets
/// and [`test_std`] gives as 0 (D-1983). With `js` the tests that exist on
/// `js` run on that host, all in one program, each module's in one process
/// (D-2262, D-2286).
///
/// # Errors
///
/// As [`test_std`].
pub fn test_std_in(
    filter: Option<&str>,
    profile: cheby_mir::Profile,
    seed: i64,
    js: Option<Host>,
) -> Result<TestReport, Error> {
    self_test(
        std_with_examples,
        PackageId::STD,
        filter,
        (profile, js),
        seed,
    )
}

/// The modules of the package `tested`, sorted by path, without those made
/// for examples.
fn std_modules(
    front: &Frontend,
    examples: &Examples,
    tested: PackageId,
) -> Vec<(ModulePath, ModuleId)> {
    let mut std_modules: Vec<(ModulePath, ModuleId)> = front
        .modules
        .iter()
        .filter(|(id, info)| info.package == tested && *id != ModuleId::BUILTIN)
        .filter(|(_, info)| !examples.all.contains_key(&info.path))
        .map(|(id, info)| (info.path.clone(), id))
        .collect();
    std_modules.sort();
    std_modules
}

/// The warnings in the modules `std_modules`, rendered: one fails the
/// self-test (D-1955). The root module's unused imports of every std module
/// are not std's.
fn std_warnings(
    front: &Frontend,
    std_modules: &[(ModulePath, ModuleId)],
    sources: &SourceMap,
    diagnostics: &[Diagnostic],
) -> Vec<String> {
    let mut warnings = Vec::new();
    for &(_, module) in std_modules {
        let Some(file) = front.modules.get(module).and_then(|info| info.file) else {
            continue;
        };
        let mut here: Vec<&Diagnostic> = diagnostics
            .iter()
            .filter(|d| !d.is_error() && d.primary_span().is_some_and(|s| s.file == file))
            .collect();
        here.sort_by_key(|d| d.primary_span().map(|s| s.range.start()));
        warnings.extend(here.into_iter().map(|d| cheby_diag::render(d, sources)));
    }
    warnings
}

/// The self-test of the package that `package` builds: the tests of its
/// modules of package `tested`, run as [`test_std_in`] says. `tested` is
/// [`PackageId::STD`] there; a test of the self-test gives a package of
/// its own and [`PackageId::LOCAL`], so a property that fails shows what
/// `seed` does to the report (D-1983).
///
/// # Errors
///
/// As [`test_std`].
fn self_test(
    package: impl Fn(Wanted, &mut SourceMap, &mut Vec<Diagnostic>) -> Result<(Package, Examples), Error>,
    tested: PackageId,
    filter: Option<&str>,
    (profile, js): (cheby_mir::Profile, Option<Host>),
    seed: i64,
) -> Result<TestReport, Error> {
    let target = js.map_or(Target::Native, |_| Target::Js);
    let mut sources = SourceMap::new();
    let mut diagnostics = Vec::new();
    let (package_of, examples) = package(Wanted::Compiling, &mut sources, &mut diagnostics)?;
    let front = frontend::run(
        package_of,
        frontend::Mode::StdTests,
        &mut sources,
        &mut diagnostics,
    )?;
    let compiling = compiling(&examples, target, || {
        let mut sources = SourceMap::new();
        let mut diagnostics = Vec::new();
        let (package, examples) = package(Wanted::Failing, &mut sources, &mut diagnostics)?;
        frontend::run(
            package,
            frontend::Mode::StdTests,
            &mut sources,
            &mut diagnostics,
        )?;
        Ok(examples.compiling(&diagnostics))
    })?;
    cheby_runtime::entry::set_program(Vec::new(), STD_TEST_PACKAGE.to_owned());
    let mut report = TestReport::default();
    let std_modules = std_modules(&front, &examples, tested);
    report.warnings = std_warnings(&front, &std_modules, &sources, &diagnostics);
    let mut for_js = Vec::new();
    for (path, module) in std_modules {
        let shown = path.to_string();
        let errors = codes_in(&front, module, &diagnostics);
        let Some(checked) = front.checked(module) else {
            report.modules.push(ModuleTests {
                path: shown,
                not_built: Some(errors.unwrap_or_else(|| "not checked".to_owned())),
                tests: Vec::new(),
            });
            continue;
        };
        let own = checked.thir.tests.iter().map(|test| StdTest {
            module,
            test,
            name: test.name.to_string(),
            should_panic: false,
        });
        let (of_examples, judged) = std_examples(
            (&front, &sources, &diagnostics),
            (&examples, &compiling),
            &path,
        );
        let mut kept = |name: &str| {
            let kept = matches_filter(&shown, name, filter);
            if !kept {
                report.filtered_out = report.filtered_out.saturating_add(1);
            }
            kept
        };
        let selected: Vec<StdTest<'_>> = own
            .chain(of_examples)
            .filter(|one| exists_on(&front, one.test, target) && kept(&one.name))
            .collect();
        let done: Vec<_> = judged
            .into_iter()
            .filter(|(example, result)| example.exists_on(target) && kept(&result.name))
            .map(|(_, result)| result)
            .collect();
        if selected.is_empty() && done.is_empty() {
            continue;
        }
        if let Some(codes) = errors {
            report
                .modules
                .push(not_built_module(shown, &selected, codes));
            continue;
        }
        if js.is_some() || selected.is_empty() {
            let at = report.modules.len();
            report.modules.push(ModuleTests {
                path: shown.clone(),
                not_built: None,
                tests: done,
            });
            if !selected.is_empty() {
                for_js.push((at, shown, selected));
            }
            continue;
        }
        let mut ran = std_module_tests(&front, &sources, shown, &selected, profile, seed)?;
        ran.tests.extend(done);
        report.modules.push(ran);
    }
    if let Some(host) = js {
        let out = CheckOutput {
            sources,
            ..CheckOutput::default()
        };
        let program = std_program(&front, &out, &mut for_js, (profile, host), &mut report)?;
        run_std_js(&program, &for_js, seed, &mut report)?;
    }
    Ok(report)
}

/// A test of the self-test: a `test` block of a std module, or one of an
/// example in its doc comments (D-197).
struct StdTest<'a> {
    /// The module that holds it: for an example, its generated one.
    module: ModuleId,
    test: &'a thir::TestDef,
    /// The name it is shown with.
    name: String,
    should_panic: bool,
}

impl<'a> StdTest<'a> {
    const fn root(&self) -> TestRoot<'a> {
        TestRoot {
            module: self.module,
            test: self.test,
        }
    }

    fn result(&self, outcome: TestOutcome) -> TestResult {
        TestResult {
            name: self.name.clone(),
            outcome: if self.should_panic {
                expecting_panic(outcome)
            } else {
                outcome
            },
        }
    }
}

/// The examples of the std module `path`: the tests of those that run, and
/// the results of the others. One that does not compile fails with its
/// diagnostics, and the others still run.
fn std_examples<'a>(
    (front, sources, diagnostics): (&'a Frontend, &SourceMap, &[Diagnostic]),
    (examples, compiling): (&'a Examples, &BTreeSet<ModulePath>),
    path: &ModulePath,
) -> (Vec<StdTest<'a>>, Vec<(&'a Example, TestResult)>) {
    let mut tests = Vec::new();
    let mut judged = Vec::new();
    let mut here: Vec<(&ModulePath, &Example)> = examples
        .all
        .iter()
        .filter(|(_, one)| one.module == *path)
        .collect();
    here.sort_by_key(|(_, one)| one.order);
    for (own, example) in here {
        let mut judge = |outcome| {
            let name = example.name.clone();
            judged.push((example, TestResult { name, outcome }));
        };
        if example.run == Run::CompileFail {
            judge(if compiling.contains(own) {
                TestOutcome::Failed(COMPILED.to_owned())
            } else {
                TestOutcome::Passed
            });
            continue;
        }
        let module = front.modules.iter().find(|(_, info)| info.path == *own);
        let Some((module, info)) = module else {
            judge(TestOutcome::NotBuilt("not checked".to_owned()));
            continue;
        };
        let errors: String = diagnostics
            .iter()
            .filter(|d| d.is_error() && d.primary_span().map(|s| s.file) == info.file)
            .map(|d| cheby_diag::render(d, sources))
            .collect();
        let checked = front.checked(module).filter(|_| errors.is_empty());
        let Some(checked) = checked else {
            judge(TestOutcome::Failed(errors));
            continue;
        };
        if example.run == Run::NoRun || checked.thir.tests.is_empty() {
            judge(TestOutcome::Passed);
            continue;
        }
        tests.extend(checked.thir.tests.iter().map(|test| StdTest {
            module,
            test,
            name: example.test_name(&test.name),
            should_panic: example.run == Run::ShouldPanic,
        }));
    }
    (tests, judged)
}

/// The tests of a std module that run on JS: its place in the report, its
/// path and the tests.
type JsModule<'a> = (usize, String, Vec<StdTest<'a>>);

/// The program of the tests of `modules` for `host`. A module that does not build
/// leaves them, with its errors in `report`.
fn std_program(
    front: &Frontend,
    out: &CheckOutput,
    modules: &mut Vec<JsModule<'_>>,
    (profile, host): (cheby_mir::Profile, Host),
    report: &mut TestReport,
) -> Result<js::test::Program, Error> {
    let build = |modules: &[JsModule<'_>]| {
        let roots: Vec<TestRoot<'_>> = modules
            .iter()
            .flat_map(|(_, _, tests)| tests.iter().map(StdTest::root))
            .collect();
        match js::test_build::build(Path::new("."), front, out, &roots, profile, None) {
            Ok(Ok(files)) => Ok(files),
            Ok(Err(diagnostics)) => Err(join_codes(&diagnostics)),
            Err(error) => Err(error.message().to_owned()),
        }
    };
    if let Ok(files) = build(modules) {
        return js::test::Program::new(host, files, None);
    }
    // The module that does not build is found by building each alone.
    modules.retain(|one| {
        let Err(codes) = build(std::slice::from_ref(one)) else {
            return true;
        };
        let (at, path, tests) = one;
        if let Some(module) = report.modules.get_mut(*at) {
            *module = not_built_module(path.clone(), tests, codes);
        }
        false
    });
    js::test::Program::new(host, build(modules).map_err(Error::new)?, None)
}

/// Runs std's tests `modules` on a JS host, with the output of each written
/// when its turn has come, and puts their results into `report`.
fn run_std_js(
    program: &js::test::Program,
    modules: &[JsModule<'_>],
    seed: i64,
    report: &mut TestReport,
) -> Result<(), Error> {
    let tests: Vec<(usize, &StdTest<'_>)> = modules
        .iter()
        .flat_map(|(at, _, tests)| tests.iter().map(move |test| (*at, test)))
        .collect();
    let sessions: Vec<SessionInit> = modules
        .iter()
        .flat_map(|(_, path, tests)| {
            tests
                .iter()
                .map(move |test| std_session(path, &test.name, seed))
        })
        .collect();
    let sizes: Vec<usize> = modules.iter().map(|(.., tests)| tests.len()).collect();
    let job = js::test::Job {
        package: STD_TEST_PACKAGE,
        sessions: &sessions,
        modules: &sizes,
        hosts: std::thread::available_parallelism().map_or(1, usize::from),
    };
    let mut sink = |index: usize, outcome: TestOutcome, chunks: Vec<Chunk>| {
        replay(chunks, &mut std::io::stdout(), &mut std::io::stderr())?;
        if let Some(&(at, test)) = tests.get(index)
            && let Some(module) = report.modules.get_mut(at)
        {
            module.tests.push(test.result(outcome));
        }
        Ok(())
    };
    match program.run(&job, &mut sink)? {
        js::test::End::Done(_) => Ok(()),
        js::test::End::WriteFailed => Err(Error::new(
            "the std self-test could not write its output".to_owned(),
        )),
    }
}

/// Builds and runs one std module's selected tests, their properties with
/// `seed`: one batch, or one batch per test when the module's batch does
/// not build.
fn std_module_tests(
    front: &Frontend,
    sources: &SourceMap,
    path: String,
    selected: &[StdTest<'_>],
    profile: cheby_mir::Profile,
    seed: i64,
) -> Result<ModuleTests, Error> {
    let roots = selected.iter().map(StdTest::root).collect();
    // One runtime per module batch (D-690), stopped when it returns.
    // Std has no manifest: the default stacks (D-660).
    let runtime = test_runtime(STD_TEST_PACKAGE, Stacks::DEFAULT, None)?;
    let mut tests = Vec::with_capacity(selected.len());
    let batch = match build_codes(front, sources, Roots::Tests(roots), profile) {
        Ok(jit) => jit,
        Err(codes) => {
            for test in selected {
                let alone = vec![test.root()];
                match build_codes(front, sources, Roots::Tests(alone), profile) {
                    // The runner tears the test's detached fibers down
                    // before it returns, so none of them can run this
                    // test's code once `jit` is dropped here (D-708,
                    // D-782); the runtime's token keeps the code until
                    // the runtime stops anyway.
                    Ok(jit) => {
                        let one = std::slice::from_ref(test);
                        let ran =
                            run_std_tests(&jit, runtime.as_ref(), &path, one, seed, &mut tests);
                        if let Err(error) = ran {
                            complete_halt(runtime);
                            drop(jit);
                            return Err(error);
                        }
                    }
                    Err(codes) => tests.push(TestResult {
                        name: test.name.clone(),
                        outcome: TestOutcome::NotBuilt(codes),
                    }),
                }
            }
            if tests
                .iter()
                .all(|t| matches!(t.outcome, TestOutcome::NotBuilt(_)))
            {
                return Ok(not_built_module(path, selected, codes));
            }
            return Ok(ModuleTests {
                path,
                not_built: None,
                tests,
            });
        }
    };
    let ran = run_std_tests(&batch, runtime.as_ref(), &path, selected, seed, &mut tests);
    if let Err(error) = ran {
        complete_halt(runtime);
        drop(batch);
        return Err(error);
    }
    Ok(ModuleTests {
        path,
        not_built: None,
        tests,
    })
}

/// The session of std module `path`'s test `name` (D-1983): `seed`, 100
/// cases, the full name `path "name"` that std's report shows, as
/// [`Selected::session`] gives `cheby test`'s, and no entries, since the
/// self-test reads no failure file.
fn std_session(path: &str, name: &str, seed: i64) -> SessionInit {
    SessionInit {
        seed,
        cases: DEFAULT_CASES,
        name: format!("{path} \"{name}\""),
        entries: Vec::new(),
    }
}

/// Runs `tests` of `jit`, std module `path`'s, one at a time and
/// uncaptured, each in an accounting domain of its own and with a session
/// of its own whose seed is `seed` (D-1983), through `cheby test`'s runner
/// with a bound of one (D-542, D-837), and appends their results to
/// `results`.
///
/// # Errors
///
/// D-803's error when a write failure ended the program during a test,
/// which stops the self-test, and an [`Error`] for an internal failure.
/// The caller halts `runtime` while `jit` lives.
fn run_std_tests(
    jit: &Jit,
    runtime: Option<&Runtime>,
    path: &str,
    tests: &[StdTest<'_>],
    seed: i64,
    results: &mut Vec<TestResult>,
) -> Result<(), Error> {
    let sessions: Vec<Arc<Session>> = tests
        .iter()
        .map(|test| Arc::new(Session::new(std_session(path, &test.name, seed))))
        .collect();
    let mut hooks = Hooks::default();
    let mut runner = Runner {
        jit,
        runtime,
        stacks: Stacks::DEFAULT,
        capture: false,
        limit: 1,
        sessions: &sessions,
        hooks: &mut hooks,
    };
    let end = runner.run(
        tests,
        |test| test.test.def,
        &mut |test, outcome, _chunks| {
            results.push(test.result(outcome));
            Ok(())
        },
    )?;
    match end {
        RunEnd::Done => Ok(()),
        RunEnd::Exited { index, status } => {
            let name = tests.get(index).map_or_default(|test| test.name.clone());
            Err(terminated(path, &name, status))
        }
        RunEnd::WriteFailed => Err(Ice::new("the std self-test could not keep a result").into()),
    }
}

/// The error that stops the std self-test when a write failure ended the
/// program during the test `name` of `module` (D-306, D-709). The
/// self-test stops there, as `cheby test` does (D-783), but says why: it
/// is a developer tool, whose report would otherwise end without a word
/// (D-803).
fn terminated(module: &str, name: &str, status: i32) -> Error {
    Error::new(format!(
        "the std self-test stopped: a write failed during test {module} \"{name}\", \
         which ended the program with status {status}"
    ))
}

/// A module none of whose selected tests built.
fn not_built_module(path: String, selected: &[StdTest<'_>], codes: String) -> ModuleTests {
    ModuleTests {
        path,
        tests: selected
            .iter()
            .map(|test| TestResult {
                name: test.name.clone(),
                outcome: TestOutcome::NotBuilt(codes.clone()),
            })
            .collect(),
        not_built: Some(codes),
    }
}

/// Builds `roots` in `profile`; a build that fails gives its distinct
/// codes, sorted and joined with `, `, or the message of the error that
/// stopped it (an internal compiler error's starts with `internal compiler
/// error: `).
fn build_codes(
    front: &Frontend,
    sources: &SourceMap,
    roots: Roots<'_>,
    profile: cheby_mir::Profile,
) -> Result<Jit, String> {
    match backend::build_reporting(front, sources, roots, false, false, profile) {
        Ok(Ok(built)) => Ok(built.jit),
        Ok(Err(diagnostics)) => Err(join_codes(&diagnostics)),
        Err(e) => Err(e.message().to_owned()),
    }
}

/// The distinct codes of `diagnostics`' errors, sorted, joined with `, `.
fn join_codes<'a>(diagnostics: impl IntoIterator<Item = &'a Diagnostic>) -> String {
    let mut codes: Vec<String> = diagnostics
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.to_string())
        .collect();
    codes.sort();
    codes.dedup();
    codes.join(", ")
}

/// The codes of the front-end errors located in `module`'s file, if any.
fn codes_in(front: &Frontend, module: ModuleId, diagnostics: &[Diagnostic]) -> Option<String> {
    let file = front.modules.get(module)?.file?;
    let here: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.is_error() && d.primary_span().is_some_and(|s| s.file == file))
        .collect();
    (!here.is_empty()).then(|| join_codes(here))
}

/// An in-memory package whose root module imports every shipped std
/// module, so that one front-end run checks them all.
pub(crate) fn std_test_package(
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Package, Error> {
    let mut text = String::from("//! Imports every shipped std module (D-542).\n\n");
    for module in std_lib::STD_MODULES {
        let _ = writeln!(text, "import std::{}", module.path);
    }
    self_test_package(sources, diagnostics, text)
}

/// [`std_test_package`] with the `wanted` examples of std's doc comments
/// (D-197) as modules of the package, which see std's `pub` items only, as
/// every caller of std does.
fn std_with_examples(
    wanted: Wanted,
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(Package, Examples), Error> {
    let mut package = std_test_package(sources, diagnostics)?;
    let mut examples = Examples::wanting(wanted);
    let mut taken = BTreeSet::new();
    for module in std_lib::STD_MODULES {
        let mut path = ModulePath::root("std");
        let mut parent = ModulePath::root(STD_TEST_PACKAGE);
        for segment in module.path.split("::") {
            path = path.child(segment);
            parent = parent.child(segment);
        }
        let display = format!("std/{}.cheby", module.path.replace("::", "/"));
        let file = sources
            .add_file(display, module.source)
            .map_err(|_| Error::from(Ice::new("a std module is too large")))?;
        let before = diagnostics.len();
        let added = examples.of_module(
            (&path, &parent),
            file,
            None,
            &mut taken,
            sources,
            diagnostics,
            &|_, _| false,
        )?;
        package.modules.extend(added);
        // A wrong tag stops the run: no test stands for it.
        let wrong = diagnostics
            .iter()
            .skip(before)
            .find(|d| d.primary_span().is_some_and(|span| span.file == file));
        if let Some(wrong) = wrong {
            return Err(Error::new(cheby_diag::render(wrong, sources)));
        }
    }
    package.modules.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((package, examples))
}

/// The in-memory package [`STD_TEST_PACKAGE`] of [`self_test`], whose one
/// module, its root, is `text`.
fn self_test_package(
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
    text: String,
) -> Result<Package, Error> {
    let manifest_text = format!("name = \"{STD_TEST_PACKAGE}\"\nversion = \"0.0.0\"\n");
    let manifest_file = sources
        .add_file("cheby.toml", manifest_text.clone())
        .map_err(|_| Error::new("internal compiler error: the std test manifest".to_owned()))?;
    let mut manifest = Manifest::parse(manifest_file, &manifest_text, diagnostics)
        .ok_or_else(|| Error::from(Ice::new("the std self-test's manifest does not parse")))?;
    // The package stands for std, which has every capability (D-2500).
    manifest.capabilities = Capabilities::ALL;
    let hashes = crate::SourceHashes::of(text.as_bytes());
    let source = parse_file(sources, "src/main.cheby", text.into_bytes(), diagnostics)?;
    if source.has_syntax_errors {
        return Err(Ice::new("the std self-test's root module does not parse").into());
    }
    Ok(Package {
        dependencies: crate::dependencies::Dependencies::default(),
        root: PathBuf::new(),
        manifest,
        modules: vec![Module {
            path: ModulePath::root(STD_TEST_PACKAGE),
            source,
            hashes,
            parsed: true,
            // `test_std` uses no cache, the only reader of these.
            syntax_diagnostics: Vec::new(),
            example: false,
        }],
    })
}

#[cfg(test)]
mod stack_tests {
    //! The `[runtime]` stacks reach every host that runs a root (D-660):
    //! `cheby run`'s `RunConfig` and `cheby test`'s stacks, and the std
    //! self-test keeps the defaults.

    use std::path::PathBuf;

    use cheby_package::Manifest;
    use cheby_runtime::entry::{AtExit, DEFAULT_ROOT_STACK_SIZE, DEFAULT_STACK_SIZE};

    use super::{PreparedTests, Stacks, TestOptions, prepare_test};
    use crate::{Prepared, RunOptions, prepare_run};

    /// A package `app` in a fresh temporary directory with a `main`, one
    /// test and `runtime` as its `[runtime]` table's lines.
    fn package(name: &str, runtime: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cheby_stacks_{}_{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            format!("name = \"app\"\nversion = \"0.1.0\"\n\n[runtime]\n{runtime}"),
        )
        .unwrap();
        std::fs::write(
            dir.join("src/main.cheby"),
            "//! Root.\n\nfn main() {\n  assert 1 == 1\n}\n\ntest \"one\" {\n  assert 1 == 1\n}\n",
        )
        .unwrap();
        dir
    }

    /// The `RunConfig` of `cheby run` and the stacks of `cheby test` for
    /// the package at `dir`.
    fn stacks_of(dir: &std::path::Path) -> (usize, usize, AtExit, Stacks) {
        let Prepared::Ready(program) = prepare_run(dir, RunOptions::default()).unwrap() else {
            panic!("the package did not build");
        };
        let PreparedTests::Ready(tests) = prepare_test(dir, &TestOptions::default()).unwrap()
        else {
            panic!("the tests did not build");
        };
        (
            program.config.root_stack_size,
            program.config.fiber_stack,
            program.config.at_exit,
            tests.stacks,
        )
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runtime_stacks_reach_run_and_test() {
        let dir = package("set", "fiber-stack = \"3MiB\"\nmain-stack = \"5MiB\"\n");
        let (main, fiber, at_exit, stacks) = stacks_of(&dir);
        assert_eq!((main, fiber), (5 << 20, 3 << 20));
        assert_eq!(at_exit, AtExit::Teardown);
        assert_eq!(
            stacks,
            Stacks {
                main: 5 << 20,
                fiber: 3 << 20
            }
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runtime_stacks_default_without_the_table() {
        let dir = package("default", "");
        let (main, fiber, _, stacks) = stacks_of(&dir);
        assert_eq!((main, fiber), (DEFAULT_ROOT_STACK_SIZE, DEFAULT_STACK_SIZE));
        assert_eq!(stacks, Stacks::DEFAULT);
        assert_eq!(
            u64::try_from(DEFAULT_ROOT_STACK_SIZE).unwrap(),
            Manifest::DEFAULT_MAIN_STACK
        );
        assert_eq!(
            u64::try_from(DEFAULT_STACK_SIZE).unwrap(),
            Manifest::DEFAULT_FIBER_STACK
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, unix))]
mod stuck_tests {
    //! D-786 in `cheby test`: a fiber that a teardown skipped goes on when
    //! its system call returns and releases what it holds into its own
    //! test's domain, so only that test's check is skipped and the tests
    //! after it are checked (D-833, which supersedes
    //! D-805's skips of later checks).

    use std::io::Write as _;
    use std::time::{Duration, Instant};

    use super::{Hooks, PreparedTests, TestOptions, TestOutcome, prepare_test};

    /// Test "a" leaves a detached fiber, holding 21 objects, blocked
    /// opening a FIFO on the blocking pool. Test "b" writes a marker file,
    /// on which the host writes to the FIFO, so that fiber unwinds and
    /// releases what it holds while "b" waits; "b" leaks a receiver. Test
    /// "c" leaks a receiver too, once the fiber is gone. The tests run one
    /// at a time, so "b" runs while the fiber lives. Under D-805, "b"'s
    /// check was skipped, because the release charged the domain all tests
    /// shared (review finding ROB2-2 of gate 2); with a domain per test the
    /// release charges "a"'s, so "b"'s check runs and finds its leak, and
    /// only "a"'s is skipped and counted.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn lifecycle_a_later_test_is_checked_while_a_skipped_fiber_lives() {
        let dir = std::env::temp_dir().join(format!("cheby_stuck_tests_{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let fifo = dir.join("fifo");
        let marker = dir.join("marker");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo failed");
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/main.cheby"),
            format!(
                "//! A skipped fiber releases its objects during a later test.\n\n\
                 import std::channel\nimport std::duration\nimport std::fiber\nimport std::io\n\
                 import std::list\nimport std::selector\n\n\
                 type Mail {{\n  Mail(channel::Receiver<Mail>)\n}}\n\n\
                 fn pause(ms: Int) -> Nil {{\n  selector::new()\n  \
                 |> selector::after(_, duration::milliseconds(ms), fn() {{ Nil }})\n  \
                 |> selector::select\n}}\n\n\
                 fn main() {{\n  Nil\n}}\n\n\
                 test \"a leaves a blocked reader\" {{\n  fiber::spawn_detached(fn() {{\n    \
                 let held = list::map(list::range(0, 20), fn(i) {{ \"item {{i}}\" }})\n    \
                 let _ = io::read_file(\"{fifo}\")\n    let _ = held\n    Nil\n  }})\n  \
                 pause(200)\n  assert True\n}}\n\n\
                 test \"b leaks a receiver\" {{\n  \
                 let assert Ok(Nil) = io::write_file(\"{marker}\", \"b\")\n  \
                 let (tx, rx) = channel::new(1)\n  let _ = channel::send(tx, Mail(rx))\n  \
                 pause(500)\n  assert True\n}}\n\n\
                 test \"c leaks a receiver too\" {{\n  let (tx, rx) = channel::new(1)\n  \
                 let _ = channel::send(tx, Mail(rx))\n  assert True\n}}\n",
                fifo = fifo.display(),
                marker = marker.display(),
            ),
        )
        .unwrap();
        let PreparedTests::Ready(mut program) =
            prepare_test(&dir, &TestOptions::default()).unwrap()
        else {
            panic!("the tests did not build");
        };
        program.set_threads(1);
        let host = {
            let (fifo, marker) = (fifo, marker);
            std::thread::spawn(move || {
                let start = Instant::now();
                while !marker.exists() {
                    assert!(start.elapsed() < Duration::from_secs(10), "no marker");
                    std::thread::sleep(Duration::from_millis(1));
                }
                let mut writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
                writer.write_all(b"x").unwrap();
            })
        };
        let mut out = Vec::new();
        let mut hooks = Hooks {
            domains: Some(Vec::new()),
            ..Hooks::default()
        };
        let report = program
            .run_with(&mut out, &mut std::io::sink(), &mut hooks)
            .unwrap();
        host.join().unwrap();
        let outcomes: Vec<(&str, bool)> = report
            .modules
            .iter()
            .flat_map(|module| &module.tests)
            .map(|test| (test.name.as_str(), test.outcome == TestOutcome::Passed))
            .collect();
        let leak_check = cheby_runtime::LEAK_CHECK_ENABLED;
        assert_eq!(
            outcomes,
            [
                ("a leaves a blocked reader", true),
                ("b leaks a receiver", !leak_check),
                ("c leaks a receiver too", !leak_check),
            ],
            "{}",
            String::from_utf8_lossy(&out)
        );
        // Only "a"'s check is skipped and counted (D-786), in its own
        // domain.
        let skipped: Vec<(usize, u64)> = hooks
            .domains
            .unwrap()
            .iter()
            .map(|(index, domain)| (*index, domain.stats().leak_checks_skipped()))
            .collect();
        assert_eq!(skipped, [(0, 1), (1, 0), (2, 0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
#[cfg(unix)]
mod runner_tests {
    //! The parallel runner (D-723): retries of a start refused a stack
    //! (D-836), the bound read at each start
    //! (D-835), and checks on a domain per
    //! test (D-691, D-771, D-833), with tests that
    //! run at once.

    use std::path::PathBuf;
    use std::sync::Arc;

    use cheby_runtime::alloc::Domain;

    use super::{Hooks, PreparedTests, TestOptions, TestOutcome, TestProgram, prepare_test};

    /// `pause(ms)`, which waits on a timer. A test that must leak sends a
    /// channel's own receiver into it (`MAIL` and `LEAK`, as
    /// `tests/ui/13-tooling/test/leak.cheby` does): binding a kernel to drop
    /// its result is E0055 since D-944.
    const HELPERS: &str = "import std::duration\nimport std::selector\n\n\
         fn pause(ms: Int) -> Nil {\n  selector::new()\n  \
         |> selector::after(_, duration::milliseconds(ms), fn() { Nil })\n  \
         |> selector::select\n}\n\n";

    /// A type whose value holds a channel's receiver: sent into its own
    /// channel, it keeps the channel alive forever, a leak the spec
    /// documents (§9.6, D-029). Needs `import std::channel`.
    const MAIL: &str = "type Mail {\n  Mail(channel::Receiver<Mail>)\n}\n\n";

    /// The statements of a test that leaks a receiver ([`MAIL`]).
    const LEAK: &str = "  let (tx, rx) = channel::new(1)\n  let _ = channel::send(tx, Mail(rx))\n";

    /// A package `app` in a fresh temporary directory whose root module
    /// holds [`HELPERS`], then `body`, compiled with every test selected,
    /// to run on `threads` workers.
    fn program(name: &str, imports: &str, body: &str, threads: usize) -> (PathBuf, TestProgram) {
        program_declaring(name, "", imports, body, threads)
    }

    /// [`program`], whose manifest declares `capabilities` (D-2496).
    fn program_declaring(
        name: &str,
        capabilities: &str,
        imports: &str,
        body: &str,
        threads: usize,
    ) -> (PathBuf, TestProgram) {
        let dir = std::env::temp_dir().join(format!("cheby_runner_{}_{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            format!("name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [{capabilities}]\n"),
        )
        .unwrap();
        let source = format!(
            "//! Tests for the runner.\n\n{imports}{HELPERS}fn main() {{\n  Nil\n}}\n\n{body}"
        );
        std::fs::write(dir.join("src/main.cheby"), source).unwrap();
        let PreparedTests::Ready(mut program) =
            prepare_test(&dir, &TestOptions::default()).unwrap()
        else {
            panic!("the tests did not build");
        };
        program.set_threads(threads);
        (dir, *program)
    }

    /// Runs `program` with `hooks`; its report's text and each test's name
    /// and whether it passed.
    fn run(program: TestProgram, hooks: &mut Hooks) -> (String, Vec<(String, TestOutcome)>) {
        let mut out = Vec::new();
        let report = program
            .run_with(&mut out, &mut std::io::sink(), hooks)
            .unwrap();
        assert!(!report.terminated);
        let outcomes = report
            .modules
            .into_iter()
            .flat_map(|module| module.tests)
            .map(|test| (test.name, test.outcome))
            .collect();
        (String::from_utf8(out).unwrap(), outcomes)
    }

    /// Whether every test passed.
    fn all_passed(outcomes: &[(String, TestOutcome)]) -> bool {
        outcomes
            .iter()
            .all(|(_, outcome)| *outcome == TestOutcome::Passed)
    }

    /// The skipped checks counted in each test's domain, by test index.
    fn skipped(domains: Option<Vec<(usize, Arc<Domain>)>>) -> Vec<(usize, u64)> {
        let mut skipped: Vec<(usize, u64)> = domains
            .unwrap()
            .iter()
            .map(|(index, domain)| (*index, domain.stats().leak_checks_skipped()))
            .collect();
        skipped.sort_unstable();
        skipped
    }

    const TWO_TESTS: &str = "test \"a waits\" {\n  pause(200)\n  assert True\n}\n\n\
         test \"b runs\" {\n  assert True\n}\n";

    /// D-836: a start refused a stack while
    /// another test runs waits for that test to end and is tried again;
    /// with no test running, the test fails with the runtime's text and
    /// the next one still runs.
    // @decisions: D-836
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runner_retries_a_start_refused_a_stack_and_fails_it_alone() {
        let (dir, retried) = program("retry", "", TWO_TESTS, 2);
        let mut first = true;
        let mut hooks = Hooks {
            refuse: Some(Box::new(move |index| {
                let refuse = index == 1 && first;
                first &= index != 1;
                refuse
            })),
            log: Some(Vec::new()),
            ..Hooks::default()
        };
        let (text, outcomes) = run(retried, &mut hooks);
        assert_eq!(
            hooks.log.unwrap(),
            [
                "started 0 bound 2 running 0",
                "refused 1 running 1",
                "ended 0",
                "started 1 bound 2 running 0",
                "ended 1",
            ]
        );
        assert!(all_passed(&outcomes), "{text}");
        let PreparedTests::Ready(mut failed) = prepare_test(&dir, &TestOptions::default()).unwrap()
        else {
            panic!("the tests did not build");
        };
        failed.set_threads(2);
        let mut hooks = Hooks {
            refuse: Some(Box::new(|index| index == 0)),
            log: Some(Vec::new()),
            ..Hooks::default()
        };
        let (text, _) = run(*failed, &mut hooks);
        assert_eq!(
            hooks.log.unwrap(),
            [
                "refused 0 running 0",
                "started 1 bound 2 running 0",
                "ended 1",
            ]
        );
        assert_eq!(
            text,
            format!(
                "test app \"a waits\" ... FAILED\ntest app \"b runs\" ... ok\n\n\
                 ---- app \"a waits\" ----\n\
                 cannot take a stack for the entry: a stack region of {} bytes could not be mapped\n\
                 \ntest result: FAILED. 1 passed; 1 failed; 0 filtered out\n",
                cheby_runtime::entry::DEFAULT_ROOT_STACK_SIZE
            )
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// §13.6, D-835: the bound on the
    /// tests running at once is the runtime's thread count when each test
    /// starts, so a test that lowers it holds back the tests that start
    /// after it, while those already running go on.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runner_bound_is_read_when_each_test_starts() {
        // "a" waits first, so that "b" to "d" start under the first count.
        let body = "test \"a lowers the count\" {\n  pause(100)\n  runtime::set_thread_count(1)\n}\n\n\
             test \"b waits\" {\n  pause(300)\n}\n\n\
             test \"c waits\" {\n  pause(300)\n}\n\n\
             test \"d waits\" {\n  pause(300)\n}\n\n\
             test \"e runs\" {\n  assert True\n}\n\n\
             test \"f runs\" {\n  assert True\n}\n";
        let (dir, program) = program("bound", "import std::runtime\n", body, 4);
        let mut hooks = Hooks {
            log: Some(Vec::new()),
            ..Hooks::default()
        };
        let (text, outcomes) = run(program, &mut hooks);
        assert!(all_passed(&outcomes), "{text}");
        let starts: Vec<String> = hooks
            .log
            .unwrap()
            .into_iter()
            .filter(|line| line.starts_with("started"))
            .collect();
        assert_eq!(
            starts,
            [
                "started 0 bound 4 running 0",
                "started 1 bound 4 running 1",
                "started 2 bound 4 running 2",
                "started 3 bound 4 running 3",
                "started 4 bound 1 running 0",
                "started 5 bound 1 running 0",
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// D-691, D-833: each test is checked on a domain
    /// of its own, so a test that leaks one object fails with the leak
    /// check's message while a test beside it allocates and frees a million
    /// strings, and that test passes.
    // @decisions: D-691
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runner_checks_each_test_on_its_own_domain() {
        let body = format!(
            "{MAIL}fn churn(n: Int, total: Int) -> Int {{\n  case n {{\n    0 => total\n    \
             _ => churn(n - 1, total + string::length(\"item {{n}}\"))\n  }}\n}}\n\n\
             test \"churns a million strings\" {{\n  assert churn(1000000, 0) > 0\n}}\n\n\
             test \"leaks a receiver\" {{\n{LEAK}  pause(50)\n}}\n"
        );
        let imports = "import std::channel\nimport std::string\n";
        let (dir, program) = program("domains", imports, &body, 2);
        let mut hooks = Hooks {
            domains: Some(Vec::new()),
            ..Hooks::default()
        };
        let (text, outcomes) = run(program, &mut hooks);
        let leak_check = cheby_runtime::LEAK_CHECK_ENABLED;
        let leaked = if leak_check {
            // The receiver and the `Mail` that holds it (D-784's line).
            TestOutcome::Failed(
                "error: leak check failed: 2 objects are still live at exit\n\
                 note: leaked 1 <Receiver>, and 1 object of other kinds\n"
                    .to_owned(),
            )
        } else {
            TestOutcome::Passed
        };
        assert_eq!(
            outcomes,
            [
                ("churns a million strings".to_owned(), TestOutcome::Passed),
                ("leaks a receiver".to_owned(), leaked),
            ],
            "{text}"
        );
        assert_eq!(skipped(hooks.domains), [(0, 0), (1, 0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// D-771 per test: a fiber of one test is refused memory by the system
    /// allocator, so that test's check, and only that one, is skipped and
    /// counted; a test running beside it that leaks still fails, and a
    /// clean one is checked.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn runner_skips_only_the_check_of_the_test_refused_memory() {
        let body = format!(
            "{MAIL}@target(native)\nfn ask(done: channel::Sender<Nil>) -> Int {{\n  let _ = done\n  \
             string::length(string::repeat(\"x\", 1152921504606846976))\n}}\n\n\
             @target(native)\ntest \"a is refused memory\" {{\n  let (done_tx, done_rx) = channel::new::<Nil>(1)\n  \
             fiber::spawn_detached(fn() {{ ask(done_tx) }})\n  \
             assert channel::receive(done_rx) == Err(Nil)\n}}\n\n\
             test \"b leaks a receiver\" {{\n{LEAK}  pause(50)\n}}\n\n\
             test \"c is clean\" {{\n  assert True\n}}\n"
        );
        let imports = "import std::channel\nimport std::fiber\nimport std::string\n";
        let (dir, program) = program("refused", imports, &body, 3);
        let mut hooks = Hooks {
            domains: Some(Vec::new()),
            ..Hooks::default()
        };
        let (text, outcomes) = run(program, &mut hooks);
        let passed: Vec<(&str, bool)> = outcomes
            .iter()
            .map(|(name, outcome)| (name.as_str(), *outcome == TestOutcome::Passed))
            .collect();
        let leak_check = cheby_runtime::LEAK_CHECK_ENABLED;
        assert_eq!(
            passed,
            [
                ("a is refused memory", true),
                ("b leaks a receiver", !leak_check),
                ("c is clean", true),
            ],
            "{text}"
        );
        assert_eq!(skipped(hooks.domains), [(0, 1), (1, 0), (2, 0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// D-857, D-859: a deadlock is judged per test, also while another test
    /// runs. Test "a" deadlocks; test "b", which runs beside it, keeps
    /// waiting on timers and the blocking pool until a marker file exists,
    /// which the host writes only when it receives "a"'s end. So "a"'s end
    /// is reported while "b" still runs, whatever the detector's latency,
    /// and "b" then passes. "a"'s failure block is the report, with the
    /// location of its receive, and no leak check runs for it (D-541).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn deadlock_of_a_test_is_reported_while_a_sibling_runs() {
        let marker = std::env::temp_dir().join(format!(
            "cheby_runner_{}_deadlock_marker",
            std::process::id()
        ));
        if marker.exists() {
            std::fs::remove_file(&marker).unwrap();
        }
        let body = format!(
            "fn wait_for_marker(tries: Int) -> Bool {{\n  \
             case io::read_file(\"{marker}\"), tries {{\n    \
             Ok(_), _ => True\n    Err(_), 0 => False\n    Err(_), _ => {{\n      \
             pause(5)\n      wait_for_marker(tries - 1)\n    }}\n  }}\n}}\n\n\
             test \"a deadlocks\" {{\n  let (tx, rx) = channel::new::<Int>(0)\n  \
             let assert Ok(n) = channel::receive(rx)\n  \
             assert channel::send(tx, n) == Ok(Nil)\n}}\n\n\
             test \"b runs until a has ended\" {{\n  assert wait_for_marker(12000)\n}}\n",
            marker = marker.display(),
        );
        let (dir, program) = program_declaring(
            "deadlock",
            "\"file-read\"",
            "import std::channel\nimport std::io\n",
            &body,
            2,
        );
        // The receive's line in the module the runner compiled.
        let source = std::fs::read_to_string(dir.join("src/main.cheby")).unwrap();
        let line = source
            .lines()
            .position(|line| line == "  let assert Ok(n) = channel::receive(rx)")
            .unwrap()
            + 1;
        let mut hooks = Hooks {
            log: Some(Vec::new()),
            ended: Some(Box::new({
                let marker = marker.clone();
                move |index| {
                    if index == 0 {
                        std::fs::write(&marker, "a has ended").unwrap();
                    }
                }
            })),
            ..Hooks::default()
        };
        let (text, outcomes) = run(program, &mut hooks);
        let report = format!(
            "fatal error: all fibers are blocked\n  \
             blocked in channel::receive at src/main.cheby:{line}:22\n"
        );
        assert_eq!(
            outcomes,
            [
                (
                    "a deadlocks".to_owned(),
                    TestOutcome::Failed(report.clone())
                ),
                ("b runs until a has ended".to_owned(), TestOutcome::Passed),
            ],
            "{text}"
        );
        // Both tests started before either ended, and "a" ended first.
        assert_eq!(
            hooks.log.unwrap(),
            [
                "started 0 bound 2 running 0",
                "started 1 bound 2 running 1",
                "ended 0",
                "ended 1",
            ]
        );
        assert_eq!(
            text,
            format!(
                "test app \"a deadlocks\" ... FAILED\ntest app \"b runs until a has ended\" ... ok\n\n\
                 ---- app \"a deadlocks\" ----\n{report}\n\
                 test result: FAILED. 1 passed; 1 failed; 0 filtered out\n"
            )
        );
        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod std_session_tests {
    //! The std self-test gives each test a session (D-1983): the seed of
    //! `cargo xtask test-std --seed`, 100 cases and the test's full name, so
    //! a std test's property reports that seed, and two tests with the same
    //! body draw other cases.

    use cheby_runtime::property::SessionInit;

    use super::{
        PackageId, STD_TEST_PACKAGE, TestOutcome, self_test, self_test_package, std_session,
    };

    /// Two tests with one body, a property that fails on every case.
    const SOURCE: &str = "//! Two tests with one body.\n\n\
         import std::gen\nimport std::property\n\n\
         test \"a\" {\n  use n <- property::for_all(gen::int_between(0, 9))\n  assert n < 0\n}\n\n\
         test \"b\" {\n  use n <- property::for_all(gen::int_between(0, 9))\n  assert n < 0\n}\n";

    /// The last line of each test's report, `seed: <seed>  replay: <token>`,
    /// when [`SOURCE`] runs as the self-test's tested module with `seed`,
    /// through the path of `cargo xtask test-std --seed`: [`self_test`],
    /// `std_module_tests` and `run_std_tests`.
    fn last_lines(seed: i64) -> Vec<String> {
        let report = self_test(
            |_, sources, diagnostics| {
                let package = self_test_package(sources, diagnostics, SOURCE.to_owned())?;
                Ok((package, crate::examples::Examples::default()))
            },
            PackageId::LOCAL,
            None,
            (cheby_mir::Profile::Debug, None),
            seed,
        )
        .unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let [module] = report.modules.as_slice() else {
            panic!("not one module: {:?}", report.modules);
        };
        assert_eq!(module.path, STD_TEST_PACKAGE);
        assert_eq!(module.not_built, None);
        module
            .tests
            .iter()
            .map(|result| {
                let TestOutcome::Failed(text) = &result.outcome else {
                    panic!("test {} did not fail: {:?}", result.name, result.outcome);
                };
                let last = text.lines().rfind(|line| line.starts_with("seed: "));
                last.unwrap_or_else(|| panic!("no seed line in\n{text}"))
                    .to_owned()
            })
            .collect()
    }

    /// A std test's session holds the seed, 100 cases, the full name that
    /// std's report shows and no entries (D-1983).
    #[test]
    fn a_std_test_has_a_session_of_its_own() {
        assert_eq!(
            std_session("std::list", "sort keeps the length", 7),
            SessionInit {
                seed: 7,
                cases: 100,
                name: "std::list \"sort keeps the length\"".to_owned(),
                entries: Vec::new(),
            }
        );
    }

    /// The report of a self-test's property shows the seed of the run, the
    /// seed changes the cases, and so does the test's full name: two tests
    /// with one body draw other cases (D-1983, D-1807).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn a_std_test_property_sees_its_seed_and_full_name() {
        let seven = last_lines(7);
        let zero = last_lines(0);
        assert_eq!(seven.len(), 2, "{seven:?}");
        assert!(
            seven
                .iter()
                .all(|line| line.starts_with("seed: 7  replay: ")),
            "{seven:?}"
        );
        assert!(
            zero.iter()
                .all(|line| line.starts_with("seed: 0  replay: ")),
            "{zero:?}"
        );
        // The same body under two names, and one name under two seeds.
        assert_ne!(seven[0], seven[1]);
        assert_ne!(zero[0], zero[1]);
        assert_ne!(
            seven[0].trim_start_matches("seed: 7"),
            zero[0].trim_start_matches("seed: 0")
        );
    }
}

#[cfg(test)]
mod options_tests {
    //! The options of `cheby test` without flags (D-1807, D-1809, D-1828).

    use super::TestOptions;

    /// No flag means seed 0, 100 cases and the failure file read and
    /// written, which the derived default must give.
    #[test]
    fn the_default_options_run_100_cases_with_the_file() {
        let options = TestOptions::default();
        assert_eq!(options.seed, 0);
        assert_eq!(options.cases, None);
        assert_eq!(options.default_cases(), 100);
        assert!(!options.no_failure_file);
        assert!(!options.prune_failures);
        let set = TestOptions {
            cases: Some(7),
            ..TestOptions::default()
        };
        assert_eq!(set.default_cases(), 7);
    }
}

#[cfg(test)]
mod failure_file_tests {
    //! The failure file's side of `cheby test` (D-1829, D-1830, D-1973,
    //! D-1974, D-1985, D-1989, D-1992, D-1995, D-2004): the test each entry
    //! goes to, the session each selected test gets, how an entry's end is
    //! judged, the entries a property did not reach, a terminated run, which
    //! writes nothing, and the notes and errors of the file.

    use std::io::Write;
    use std::path::{Path, PathBuf};

    use cheby_iface::{DefId, DefIndex, ModuleId};
    use cheby_package::Target;
    use cheby_runtime::property::{SessionEntry, SessionInit};

    use super::{
        Hooks, PreparedTests, Selected, TestOptions, TestReport, entry_kinds, give_entries,
        prepare_test, write_error_text,
    };
    use crate::failures::{self, EntryKind, FailureFile};
    use crate::parse_module_path;

    /// A selected test of `module` named `name`, with no entries yet.
    fn selected(module: &str, name: &str) -> Selected {
        Selected {
            module: module.to_owned(),
            name: name.to_owned(),
            def: DefId::new(ModuleId::from_u32(1), DefIndex::from_u32(0)),
            entries: Vec::new(),
            should_panic: false,
        }
    }

    /// Entries of a test on native (with no target, `native` and `js`),
    /// of a test that is gone, of a test that runs only on `js`, of a
    /// submodule's test and of a module that does not exist.
    const FILE: &str = "[app \"a\" 1]\nreplay: A1\n\n[app \"a\" 1 js]\nreplay: A3\n\n\
        [app \"a\" 2 native]\nreplay: A2\n\n[app \"gone\" 1]\nreplay: G\n\n\
        [app \"js only\" 1]\nreplay: J\n\n[app::util \"b\" 1]\nreplay: B\n\n\
        [other \"c\" 1]\nreplay: C\n";

    fn file() -> FailureFile {
        failures::parse(FILE).unwrap()
    }

    /// Every local test on any target.
    fn every() -> Vec<(String, String)> {
        [("app", "a"), ("app", "js only"), ("app::util", "b")]
            .iter()
            .map(|&(module, name)| (module.to_owned(), name.to_owned()))
            .collect()
    }

    /// Without a filter or `--module`, an entry goes to the selected test
    /// of its name, a `native` entry too (D-1992, D-2047); one of a test that does
    /// not exist on any target is an orphan, and a `js` entry and one of a
    /// test that runs only on `js` are untouched (D-1829, D-1974).
    #[test]
    fn entries_go_to_the_selected_tests_of_their_names() {
        let tests = [selected("app", "a"), selected("app::util", "b")];
        let kinds = entry_kinds(&file(), Target::Native, &tests, &every(), None, None);
        assert_eq!(
            kinds,
            [
                EntryKind::Selected(0),
                EntryKind::Untouched,
                EntryKind::Selected(0),
                EntryKind::Orphan,
                EntryKind::Untouched,
                EntryKind::Selected(1),
                EntryKind::Orphan,
            ]
        );
    }

    /// A filter or `--module` leaves the entries outside it untouched, an
    /// orphan included; an orphan inside it is still one (D-1974).
    #[test]
    fn a_filter_and_a_module_leave_other_entries_untouched() {
        let tests = [selected("app::util", "b")];
        let filtered = entry_kinds(
            &file(),
            Target::Native,
            &tests,
            &every(),
            None,
            Some("util"),
        );
        let scope = parse_module_path("app::util").unwrap();
        let scoped = entry_kinds(
            &file(),
            Target::Native,
            &tests,
            &every(),
            Some(&scope),
            None,
        );
        for kinds in [filtered, scoped] {
            assert_eq!(
                kinds,
                [
                    EntryKind::Untouched,
                    EntryKind::Untouched,
                    EntryKind::Untouched,
                    EntryKind::Untouched,
                    EntryKind::Untouched,
                    EntryKind::Selected(0),
                    EntryKind::Untouched,
                ]
            );
        }
        let tests = [selected("app", "a")];
        let gone = entry_kinds(
            &file(),
            Target::Native,
            &tests,
            &every(),
            None,
            Some("gone"),
        );
        assert_eq!(gone.get(3), Some(&EntryKind::Orphan));
        assert!(
            gone.iter()
                .enumerate()
                .all(|(at, kind)| at == 3 || *kind == EntryKind::Untouched)
        );
        let app = parse_module_path("app").unwrap();
        let rooted = entry_kinds(&file(), Target::Native, &tests, &every(), Some(&app), None);
        assert_eq!(
            rooted.get(6),
            Some(&EntryKind::Untouched),
            "`other` is outside `app`"
        );
        assert_eq!(rooted.first(), Some(&EntryKind::Selected(0)));
    }

    /// Each selected test's session holds the run's seed and case count,
    /// its full name and its entries, by index into the file, in the
    /// file's order (D-1830).
    #[test]
    fn each_selected_test_gets_its_session() {
        let mut tests = [selected("app", "a"), selected("app::util", "b")];
        let file = file();
        let kinds = entry_kinds(&file, Target::Native, &tests, &every(), None, None);
        give_entries(&file, &kinds, &mut tests);
        let [a, b] = &tests;
        assert_eq!(
            a.session(7, 3),
            SessionInit {
                seed: 7,
                cases: 3,
                name: "app \"a\"".to_owned(),
                entries: vec![
                    SessionEntry {
                        index: 0,
                        property: 1,
                        token: "A1".to_owned(),
                    },
                    SessionEntry {
                        index: 2,
                        property: 2,
                        token: "A2".to_owned(),
                    },
                ],
            }
        );
        assert_eq!(b.session(0, 100).name, "app::util \"b\"");
        assert_eq!(
            b.session(0, 100).entries,
            [SessionEntry {
                index: 5,
                property: 1,
                token: "B".to_owned(),
            }]
        );
    }

    /// A writer whose every write fails.
    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("broken"))
        }
    }

    /// A writer that fails at the summary line, after the blocks.
    struct BrokenAtSummary;

    impl Write for BrokenAtSummary {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if String::from_utf8_lossy(bytes).contains("test result") {
                Err(std::io::Error::other("broken"))
            } else {
                Ok(bytes.len())
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A root module with one failing property, shrunk to `5`.
    const FAILS: &str = "//! Root.\n\nimport std::gen\nimport std::property\n\n\
        test \"fails\" {\n  use n <- property::for_all(gen::int_between(0, 9))\n  \
        assert n < 5\n}\n";

    /// A fresh package `app` in a directory named after `tag`, whose root
    /// module is `source` and whose `cheby.failures`, if any, is `failures`.
    fn package(tag: &str, source: &str, failures: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cheby_failures_{tag}_{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.cheby"), source).unwrap();
        if let Some(text) = failures {
            std::fs::write(dir.join(failures::FILE_NAME), text).unwrap();
        }
        dir
    }

    /// Runs the tests of the package at `dir`, its standard output going
    /// to `out`.
    fn run_into(dir: &Path, out: &mut dyn Write) -> TestReport {
        let PreparedTests::Ready(program) = prepare_test(dir, &TestOptions::default()).unwrap()
        else {
            panic!("the tests did not build");
        };
        program
            .run_with(out, &mut std::io::sink(), &mut Hooks::default())
            .unwrap()
    }

    /// Runs the tests of the package at `dir`: the report and the standard
    /// output.
    fn run(dir: &Path) -> (TestReport, String) {
        let mut out = Vec::new();
        let report = run_into(dir, &mut out);
        (report, String::from_utf8(out).unwrap())
    }

    /// The package's `cheby.failures`.
    fn failure_file(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(failures::FILE_NAME)).unwrap()
    }

    /// The `draw:` texts of the entry of `header` and `token` in `text`.
    fn draws_of(text: &str, header: &str, token: &str) -> Vec<String> {
        let file = failures::parse(text).unwrap();
        let entry = file
            .entries
            .iter()
            .find(|entry| entry.header.render() == header && entry.token == token)
            .unwrap_or_else(|| panic!("no entry {header} {token} in\n{text}"));
        entry.draws.clone()
    }

    /// A run that a failed write ends writes no failure file and has no
    /// notes, though its property failed (D-1985), also when only the
    /// summary's write fails; the same run that ends writes the entry.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn a_terminated_run_writes_no_failure_file() {
        let dir = package("terminated", FAILS, None);
        let report = run_into(&dir, &mut Broken);
        assert!(report.terminated);
        assert_eq!(report.notes, Vec::<String>::new());
        assert!(!dir.join(failures::FILE_NAME).exists());
        let report = run_into(&dir, &mut BrokenAtSummary);
        assert!(report.terminated);
        assert_eq!(report.notes, Vec::<String>::new());
        assert!(!dir.join(failures::FILE_NAME).exists());
        let (report, _) = run(&dir);
        assert!(!report.terminated);
        assert_eq!(report.notes, Vec::<String>::new());
        let written = failure_file(&dir);
        assert!(
            written.contains("\n[app \"fails\" 1]\nreplay: "),
            "{written}"
        );
        assert!(written.ends_with("\ndraw: 5\n"), "{written}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An entry runs before the generated cases. A failing one is
    /// reported from the file and keeps its entry; a passing one without
    /// `draw:` lines gains them; a passing one whose draws print another
    /// text is stale, with a note that names its token, and the file is
    /// left as it was (D-1829, D-1973, D-1974, D-1989, D-2004).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn an_entry_runs_first_and_is_judged_by_its_end() {
        let dir = package("entry", FAILS, None);
        let (report, _) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        let first = failure_file(&dir);
        assert!(first.ends_with("\ndraw: 5\n"), "{first}");
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        assert!(
            out.contains("\nproperty failed on a case of cheby.failures, shrunk in "),
            "{out}"
        );
        assert_eq!(report.notes, Vec::<String>::new());
        assert_eq!(failure_file(&dir), first);
        std::fs::write(dir.join("src/main.cheby"), FAILS.replace("n < 5", "n <= 9")).unwrap();
        let bare = first.replace("\ndraw: 5\n", "\n");
        std::fs::write(dir.join(failures::FILE_NAME), &bare).unwrap();
        let (report, _) = run(&dir);
        assert_eq!(report.exit_status(), 0);
        assert_eq!(report.notes, Vec::<String>::new());
        assert_eq!(
            failure_file(&dir),
            first,
            "the passing entry gains its line"
        );
        let other = first.replace("\ndraw: 5\n", "\ndraw: 4\n");
        std::fs::write(dir.join(failures::FILE_NAME), &other).unwrap();
        let (report, _) = run(&dir);
        assert_eq!(report.exit_status(), 0);
        // The note names the entry's token (D-2004).
        let parsed = failures::parse(&other).unwrap();
        let token = &parsed.entries.first().unwrap().token;
        assert_eq!(
            report.notes,
            [format!(
                "note: stale entry in cheby.failures: [app \"fails\" 1] replay: {token}\n"
            )]
        );
        assert_eq!(failure_file(&dir), other);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A property failure that the test catches, so that the test passes,
    /// writes no entry (D-1973).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn a_caught_failure_writes_no_entry() {
        let source = "//! Root.\n\nimport std::fiber\nimport std::gen\nimport std::property\n\n\
            test \"caught\" {\n  let outcome = {\n    use _ <- fiber::scope()\n    \
            use n <- property::for_all(gen::int_between(0, 9))\n    assert n < 5\n  }\n  \
            let assert Err(_) = outcome\n}\n";
        let dir = package("caught", source, None);
        let (report, _) = run(&dir);
        assert_eq!(report.exit_status(), 0);
        assert_eq!(report.notes, Vec::<String>::new());
        assert!(!dir.join(failures::FILE_NAME).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The tokens of three cases of `gen::int_between(0, 9)`, `5`, `7` and
    /// `3`, from the entries of a first run.
    fn tokens() -> [String; 3] {
        let test = |name: &str, value: u32| {
            format!(
                "test \"{name}\" {{\n  use n <- property::for_all(gen::int_between(0, 9))\n  \
                 assert n != {value}\n}}\n"
            )
        };
        let source = format!(
            "//! Root.\n\nimport std::gen\nimport std::property\n\n{}\n{}\n{}",
            test("five", 5),
            test("seven", 7),
            test("three", 3)
        );
        let dir = package("tokens", &source, None);
        let (report, _) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        let file = failures::parse(&failure_file(&dir)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        ["five", "seven", "three"].map(|name| {
            let entry = file
                .entries
                .iter()
                .find(|entry| entry.header.name == name)
                .unwrap_or_else(|| panic!("no entry of {name}"));
            entry.token.clone()
        })
    }

    /// An exit outside a case cuts the property off (D-1985, D-1989,
    /// D-2056): a detached fiber that the test spawned before its property,
    /// outside every case, waits for the marker file that the case of entry
    /// 7 writes before it starts a child, and then calls `process::exit`
    /// while that case is open. The exit ends the test, not the case, so
    /// entry 5, which passed first, gains its line, and entries 7 and 3,
    /// which got no verdict, are left alone, and no entry is added. The
    /// marker, not a fixed sleep, orders the exit after entry 5's replay.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn entries_an_exit_outside_a_case_cut_off_are_left_alone() {
        let [five, seven, three] = tokens();
        let header = "[app \"exits outside\" 1]";
        let listed: String = [&five, &seven, &three]
            .iter()
            .map(|token| [header, "\nreplay: ", token.as_str(), "\n\n"].concat())
            .collect();
        let dir = package("exits_outside", "", Some(&listed));
        let marker = dir.join("entry_seven");
        let source = format!(
            "//! Root.\n\nimport std::duration\nimport std::fiber\nimport std::gen\nimport std::io\n\
             import std::process\nimport std::property\nimport std::result\nimport std::time\n\n\
             /// Exits once the file at `path` exists.\n\
             fn exit_once_marked(path: String) {{\n  case result::is_ok(io::read_file(path)) {{\n    \
             True => process::exit(3)\n    False => {{\n      \
             time::sleep(duration::milliseconds(5))\n      exit_once_marked(path)\n    }}\n  }}\n}}\n\n\
             test \"exits outside\" {{\n  fiber::spawn_detached(fn() {{ exit_once_marked({marker:?}) }})\n  \
             use n <- property::for_all(gen::int_between(0, 9))\n  case n == 7 {{\n    \
             True => {{\n      let assert Ok(_) = io::write_file({marker:?}, \"7\")\n      \
             let _ = process::run(process::command(\"sleep\", [\"10\"]))\n      \
             Nil\n    }}\n    False => Nil\n  }}\n  assert n < 100\n}}\n",
            marker = marker.to_str().unwrap()
        );
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [\"file-read\"]\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.cheby"), source).unwrap();
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1, "{out}");
        assert!(
            out.contains("\nprocess::exit called with status 3\n"),
            "{out}"
        );
        assert!(!out.contains("property failed"), "{out}");
        assert_eq!(report.notes, Vec::<String>::new());
        let written = failure_file(&dir);
        assert_eq!(failures::parse(&written).unwrap().entries.len(), 3);
        assert_eq!(draws_of(&written, header, &five), ["5"]);
        assert_eq!(draws_of(&written, header, &seven), Vec::<String>::new());
        assert_eq!(draws_of(&written, header, &three), Vec::<String>::new());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Entries that a property did not reach are left alone: those after
    /// its second entry, which fails because its case calls `process::exit`,
    /// an ending of the case that the entry keeps its draws for (D-2056,
    /// D-2049), so the first failing entry stops the property, and those
    /// after a cancellation through its second entry, while the test's next
    /// property runs its own entry (D-1985, D-1989). An entry whose replay
    /// is not deterministic stays as it was, and no entry is added (D-1995).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn entries_a_property_did_not_reach_are_left_alone() {
        let [five, seven, three] = tokens();
        let entries = |header: &str, tokens: &[&String]| {
            tokens
                .iter()
                .map(|token| [header, "\nreplay: ", token.as_str(), "\n\n"].concat())
                .collect::<String>()
        };
        let exits = "//! Root.\n\nimport std::gen\nimport std::process\nimport std::property\n\n\
            test \"exits\" {\n  use n <- property::for_all(gen::int_between(0, 9))\n  \
            case n == 7 {\n    True => process::exit(3)\n    False => Nil\n  }\n  \
            assert n < 100\n}\n";
        let header = "[app \"exits\" 1]";
        let dir = package(
            "exits",
            exits,
            Some(&entries(header, &[&five, &seven, &three])),
        );
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        assert!(out.contains("process::exit called with status 3"), "{out}");
        assert_eq!(report.notes, Vec::<String>::new());
        let written = failure_file(&dir);
        assert_eq!(failures::parse(&written).unwrap().entries.len(), 3);
        assert_eq!(draws_of(&written, header, &five), ["5"]);
        // D-2056: the exit ends the case, so entry 7 fails with its draws.
        assert_eq!(draws_of(&written, header, &seven), ["7"]);
        assert_eq!(draws_of(&written, header, &three), Vec::<String>::new());
        std::fs::remove_dir_all(&dir).unwrap();

        // The case of entry 7 runs a loop that reaches no decision point,
        // which the outer timeout cancels (D-2058).
        let cut = "//! Root.\n\nimport std::duration\nimport std::fiber\nimport std::gen\n\
            import std::property\n\n\
            fn spin(n: Int) -> Int {\n  spin(n + 1)\n}\n\n\
            test \"cut\" {\n  let outcome = {\n    \
            use <- fiber::timeout(duration::milliseconds(200))\n    \
            use n <- property::for_all(gen::int_between(0, 9))\n    let _ = case n == 7 {\n      \
            True => spin(0)\n      False => 0\n    }\n    \
            assert n < 100\n  }\n  let assert Err(fiber::TimedOut) = outcome\n  \
            use m <- property::for_all(gen::int_between(0, 9))\n  assert m < 100\n}\n";
        let first = "[app \"cut\" 1]";
        let second = "[app \"cut\" 2]";
        let listed = entries(first, &[&five, &seven, &three]) + &entries(second, &[&five]);
        let dir = package("cut", cut, Some(&listed));
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 0, "{out}");
        assert_eq!(report.notes, Vec::<String>::new());
        let written = failure_file(&dir);
        assert_eq!(failures::parse(&written).unwrap().entries.len(), 4);
        assert_eq!(draws_of(&written, first, &five), ["5"]);
        assert_eq!(draws_of(&written, first, &seven), Vec::<String>::new());
        assert_eq!(draws_of(&written, first, &three), Vec::<String>::new());
        assert_eq!(draws_of(&written, second, &five), ["5"]);
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = package("flaky", "", None);
        let marker = dir.join("marker");
        let flaky = format!(
            "//! Root.\n\nimport std::file\nimport std::gen\nimport std::property\n\
             import std::result\n\n\
             test \"flaky\" {{\n  use n <- property::for_all(gen::int_between(0, 9))\n  \
             let created = file::create_new({:?})\n  \
             assert result::is_error(created) || n > 100\n}}\n",
            marker.to_str().unwrap()
        );
        std::fs::write(dir.join("src/main.cheby"), flaky).unwrap();
        let listed = entries("[app \"flaky\" 1]", &[&five]);
        std::fs::write(dir.join(failures::FILE_NAME), &listed).unwrap();
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        assert!(out.contains("\nproperty is not deterministic\n"), "{out}");
        assert_eq!(report.notes, Vec::<String>::new());
        assert_eq!(failure_file(&dir), listed, "the file is left as it was");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A property that fails on its `with_replay` token adds no entry: the
    /// test fails with the token's report, and no file is written (D-2004).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn a_failing_with_replay_token_adds_no_entry() {
        let [five, _, _] = tokens();
        let source = format!(
            "//! Root.\n\nimport std::gen\nimport std::property\n\n\
             test \"replayed\" {{\n  use <- property::with_replay(\"{five}\")\n  \
             use n <- property::for_all(gen::int_between(0, 9))\n  assert n != 5\n}}\n"
        );
        let dir = package("replayed", &source, None);
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1);
        assert!(out.contains("property failed on its replay token"), "{out}");
        assert_eq!(report.notes, Vec::<String>::new());
        assert!(!dir.join(failures::FILE_NAME).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A `cheby.failures` that exists and cannot be read, here a directory,
    /// is the tool error `cannot read cheby.failures: <error>` before any
    /// test is compiled, so a package with a type error gives it too; the
    /// system's text is not pinned. Without the failure file the same
    /// package fails to compile (D-2004).
    #[test]
    fn an_unreadable_failure_file_is_a_tool_error_before_any_compile() {
        let source = "//! Root.\n\ntest \"typed\" {\n  let n: Int = \"one\"\n  assert n == 1\n}\n";
        let dir = package("unreadable", source, None);
        std::fs::create_dir(dir.join(failures::FILE_NAME)).unwrap();
        let Err(error) = prepare_test(&dir, &TestOptions::default()) else {
            panic!("an unreadable failure file is an error");
        };
        let prefix = "cannot read cheby.failures: ";
        assert!(error.message().starts_with(prefix), "{}", error.message());
        assert!(error.message().len() > prefix.len(), "{}", error.message());
        let without = TestOptions {
            no_failure_file: true,
            ..TestOptions::default()
        };
        assert!(matches!(
            prepare_test(&dir, &without),
            Ok(PreparedTests::CompileFailed(_))
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The `<error>` of `note: cannot write cheby.failures: <error>` is the
    /// I/O error's text, or `line <N>: <message>` for a re-read that does
    /// not parse, without the file's name again (D-1975, D-2004).
    #[test]
    fn the_write_note_gives_the_error_or_the_line() {
        let write = failures::WriteError::Write(std::io::Error::other("disk full"));
        assert_eq!(write_error_text(&write), "disk full");
        let reread =
            failures::WriteError::Reread(failures::ReadError::Io(std::io::Error::other("gone")));
        assert_eq!(write_error_text(&reread), "gone");
        let parse =
            failures::WriteError::Reread(failures::ReadError::Parse(failures::ParseError {
                line: 3,
                message: "a line outside an entry".to_owned(),
            }));
        assert_eq!(write_error_text(&parse), "line 3: a line outside an entry");
    }

    /// A `cheby.failures` that no longer parses when the run re-reads it
    /// to add an entry, here one the test itself overwrote, gives the one
    /// note `note: cannot write cheby.failures: line <N>: <message>`, keeps
    /// the status and leaves the file as it is (D-1975, D-2004).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "runs JIT-compiled code; Windows support is M6 (D-545)"
    )]
    fn a_failure_file_that_no_longer_parses_is_a_note() {
        let dir = package("reread", "", None);
        let path = dir.join(failures::FILE_NAME);
        let source = format!(
            "//! Root.\n\nimport std::file\nimport std::gen\nimport std::property\n\n\
             test \"junk\" {{\n  let assert Ok(_) = {{\n    \
             use handle <- file::with_create({:?})\n    file::write(handle, \"junk\\n\")\n  }}\n  \
             use n <- property::for_all(gen::int_between(0, 9))\n  assert n < 5\n}}\n",
            path.to_str().unwrap()
        );
        std::fs::write(dir.join("src/main.cheby"), source).unwrap();
        let (report, out) = run(&dir);
        assert_eq!(report.exit_status(), 1, "{out}");
        assert_eq!(
            report.notes,
            ["note: cannot write cheby.failures: line 1: a line outside an entry\n"]
        );
        assert_eq!(failure_file(&dir), "junk\n", "the file is left as it was");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A run whose failure file cannot be written, here because the
    /// package's directory is read-only, prints `note: cannot write
    /// cheby.failures: <error>` after the summary, writes nothing, and
    /// keeps its status (D-1975, D-2004). The system's text is not pinned.
    #[cfg(unix)]
    #[test]
    fn a_failed_write_is_a_note() {
        use std::os::unix::fs::PermissionsExt as _;
        /// Makes the directory writable again when dropped, so a panic in
        /// `run` leaves no read-only directory behind.
        struct Writable<'a>(&'a Path);
        impl Drop for Writable<'_> {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
            }
        }
        let dir = package("read_only", FAILS, None);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let writable_again = Writable(&dir);
        // Root writes into a read-only directory anyway: then there is
        // nothing to check.
        let probe = dir.join("probe");
        let writable = std::fs::write(&probe, "").is_ok();
        let _ = std::fs::remove_file(&probe);
        let ran = (!writable).then(|| run(&dir));
        drop(writable_again);
        if let Some((report, _)) = ran {
            assert_eq!(report.exit_status(), 1);
            let [note] = report.notes.as_slice() else {
                panic!("one note: {:?}", report.notes);
            };
            let error = note.strip_prefix("note: cannot write cheby.failures: ");
            assert!(
                error.is_some_and(|error| !error.contains("cheby.failures")),
                "{note}"
            );
            assert!(!dir.join(failures::FILE_NAME).exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod judge_tests {
    //! The failure block of a test (D-598, D-1825).

    use cheby_runtime::abi::PanicKind;
    use cheby_runtime::panic::PanicReport;

    use super::{panic_text, property_block};

    /// A failing property's block is its report alone, with no `panicked
    /// at` line, and then the backtrace of its reported run when it has
    /// one (D-1825, D-1979). Any other panic's block is its report as
    /// printed.
    #[test]
    fn a_failing_property_s_block_is_its_report() {
        let report = "property failed after 1 case, shrunk in 0 runs\npanicked at a.cheby:2:3:\nno";
        let property = PanicReport::new(PanicKind::Property, Some(report), "a.cheby:1:1");
        assert_eq!(panic_text(&property), format!("{report}\n"));
        let backtrace = "backtrace:\n  0: main\n";
        assert_eq!(
            property_block(report, Some(backtrace)),
            format!("{report}\nbacktrace:\n  0: main\n")
        );
        let other = PanicReport::new(PanicKind::Explicit, Some("no"), "a.cheby:2:3");
        assert_eq!(panic_text(&other), "panicked at a.cheby:2:3:\nno\n");
    }
}
