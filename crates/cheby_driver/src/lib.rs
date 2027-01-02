//! Build driver: runs the compiler's phases over a package (§13.12,
//! architecture.md §4).
//!
//! - [`load_package`] reads `cheby.toml` (§13.3), discovers the modules
//!   (§7.2), and lexes, parses and validates every module (phase A).
//! - [`check`] runs every implemented front-end phase for `cheby check`
//!   (D-282): phase A, then, if it reported no error, the import graph,
//!   name resolution and type checking over the package and the std
//!   modules it reaches (G1, G2). [`check_syntax`] stops after phase A.
//!   Without front-end errors it then evaluates every constant of the
//!   package (D-459, D-534). [`check_with`] takes `--target` (D-550) and
//!   `--deny-warnings` (D-549).
//! - [`configure_jobs`] sizes the worker pool of the build graph and code
//!   generation for `-j`/`--jobs` (D-551).
//! - [`prepare_run`] and [`Program::run`] are `cheby run` (G3): the front
//!   end, then MIR of the items reachable from the program's `main`, the
//!   JIT, the constants `main` reaches, and `main` (D-137). Unresolved
//!   native symbols (E0053) and constant-evaluation errors are reported
//!   like compile errors before `main` runs; lowering reports nothing
//!   (D-554).
//! - [`build_js`] and [`prepare_run_js`] are `cheby build` and
//!   `cheby run` for `js` (M4).
//! - [`prepare_test`] and [`TestProgram::run`] are `cheby test` (G4,
//!   D-541), and [`test_std`] tests the standard library itself (D-542).
//! - With `--reuse-report` ([`RunOptions::reuse_report`],
//!   [`TestOptions::reuse_report`]) the build also gives the reuse report
//!   of the package's own code ([`Program::reuse_report`],
//!   [`TestProgram::reuse_report`]; D-717), which the CLI prints after the
//!   warnings and before anything runs.
//! - [`dump_mir`] and [`dump_clif`] print the MIR and CLIF that running
//!   the root module's `main` compiles, for goldens and the determinism
//!   checks.
//! - [`bench_build`] times checking and code generation for
//!   `cargo xtask bench-compile` (I1).
//!
//! The build graph runs on rayon's global pool (D-263), which
//! [`configure_jobs`] builds. [`check_cached`], [`prepare_run_cached`] and
//! [`prepare_test_cached`] are the commands' entry points through the build
//! cache ([`Cache`]): each package module's front record is looked up and
//! written (D-955), and its diagnostics replayed (D-965); the cacheless
//! entry points stay for tests, the REPL and `xtask bench-build` (D-964,
//! D-975). Output is deterministic (D-264) and never depends on the
//! cache (D-268): results are
//! merged in a fixed order whatever the number of threads, and
//! diagnostics are sorted by [`SourceMap::sort`].
//!
//! With `--deny-warnings` (D-549) a [`CheckOutput`] counts its warnings
//! as errors: [`CheckOutput::has_errors`] is true when there is one, so
//! nothing after the front end runs, and [`CheckOutput::render_with`]
//! renders each as `error[W…]`, the first with a note naming the flag.

use std::fmt;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cheby_diag::{
    Colors, Diagnostic, FileId, Severity, SourceMap, Span, TextRange, TextSize, codes, render_with,
};
use cheby_iface::Ice;
use cheby_jit::{Jit, JitError};
use cheby_package::{MANIFEST_FILE, Manifest, ModulePath, PackageError, Targets};
use cheby_runtime::RunConfig;
use cheby_runtime::entry::AtExit;
use cheby_syntax::SyntaxTree;

pub mod analysis;
mod aot;
mod backend;
mod borrowing;
pub mod cache;
mod code_cache;
pub mod completion;
pub mod dependencies;
pub mod examples;
mod failures;
pub mod fetch;
mod fix;
mod frontend;
pub mod grants;
mod js;
mod linker;
mod load_set;
mod native;
pub mod packs;
pub mod phases;
pub mod proofs;
mod reuse_replay;
mod reuse_report;
mod second_check;
pub mod session;
mod std_cache;
pub mod std_lib;
mod test;
mod verify;
mod warm_keys;
pub mod watched;
pub mod windows_libs;

pub use aot::{BuildOptions, BuildOutcome, build_cached, build_cached_with, build_target};
pub use cheby_mir::Profile;
pub use cheby_package::{EXTENSION, is_valid_name, module_file, suggest_name};
pub use cheby_package::{Kind, Platform, Target};
pub use cheby_package::{VerifyLevel, canonicalize};
pub use fix::{AppliedFix, apply_fixes};
pub use js::{
    Host, JsEvaluator, JsOutput, JsProgram, PreparedJs, build_js, evaluate_constants_with,
    prepare_run_js,
};
pub use test::prepare_test_file_cached;
pub use test::{
    ModuleTests, PageTest, PageTests, PreparedTests, ReportStyle, TestCounts, TestOptions,
    TestOutcome, TestProgram, TestReport, TestResult, prepare_test, prepare_test_cached,
    prepare_test_page_cached, test_std, test_std_in,
};
pub use verify::{
    VerifyInput, VerifyPlan, VerifyStart, verify_input, verify_plan, verify_std_input,
};

/// What a command reads and writes in the build cache (D-956 to D-965):
/// the store, the lookup log of `CHEBY_CACHE_LOG` (D-973), and whether
/// lookups read the store at all. `CHEBY_DUMP_DIR` bypasses every read and
/// still writes (D-965), so a dump shows everything the command compiled.
/// The REPL and `xtask bench-build` use none (D-964, D-975).
#[derive(Debug)]
pub struct Cache {
    pub(crate) store: cache::Store,
    pub(crate) log: cache::CacheLog,
    pub(crate) reads: bool,
    /// The driver's counts, never printed: the package modules each front
    /// end of the command parsed and checked from source, by path, once
    /// per parse and per check (D-1135).
    counts: Arc<std::sync::Mutex<Counts>>,
}

/// The package modules a command's front ends parsed and checked.
#[derive(Debug, Default)]
struct Counts {
    parsed: Vec<String>,
    checked: Vec<String>,
}

/// Adds the modules `parsed` and `checked` to `counts`.
fn count(counts: &std::sync::Mutex<Counts>, parsed: Vec<String>, checked: Vec<String>) {
    let mut counts = counts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    counts.parsed.extend(parsed);
    counts.checked.extend(checked);
}

impl Cache {
    /// D-959's command path: the cache `CHEBY_CACHE` or the OS default
    /// names, or a fresh temporary cache when that one cannot be created or
    /// written, whose reason comes back for the caller's note.
    ///
    /// # Errors
    ///
    /// [`cache::StoreError::RelativeCacheVar`] and
    /// [`cache::StoreError::UnsafeRoot`], which never fall back, and the
    /// temporary cache's error when it cannot be created either: tool
    /// errors (D-959).
    pub fn open(
        env: &cache::CacheEnv,
        build: cache::BuildId,
        log: cache::CacheLog,
    ) -> Result<(Self, Option<cache::Fallback>), cache::StoreError> {
        let (store, fallback) = cache::Store::open_or_temporary(env, build)?;
        Ok((Self::with_store(store, log), fallback))
    }

    /// A cache over an opened store. Reads are bypassed when
    /// `CHEBY_DUMP_DIR` is set (D-965).
    #[must_use]
    pub fn with_store(store: cache::Store, log: cache::CacheLog) -> Self {
        Self {
            store,
            log,
            reads: std::env::var_os("CHEBY_DUMP_DIR").is_none(),
            counts: Arc::default(),
        }
    }

    /// `v1/solver/` in the cache, where `cheby verify` keeps the solver it
    /// fetched, one directory per version, platform and sum (D-2707).
    /// Trimming never enters it, as `runtime/` and `linker/`.
    #[must_use]
    pub fn solver_dir(&self) -> PathBuf {
        self.store.layout_dir().join(cache::SOLVER_DIR)
    }

    /// `v1/windows/` in the cache, where Microsoft's libraries for a link
    /// for Windows are kept, one directory per platform and pinned set, with
    /// the record of the accepted terms (D-3132, D-3133). Trimming never
    /// enters it, as `solver/`.
    #[must_use]
    pub fn windows_dir(&self) -> PathBuf {
        self.store.layout_dir().join(cache::WINDOWS_DIR)
    }

    /// `v1/packs/` in the cache, where the runtime archives of other platforms
    /// are kept, one directory per platform and sum (D-3192). Trimming never
    /// enters it, as `runtime/`.
    #[must_use]
    pub fn packs_dir(&self) -> PathBuf {
        self.store.layout_dir().join(cache::PACKS_DIR)
    }

    /// Adds a front end's parsed and checked package modules to the
    /// command's counts.
    pub(crate) fn count(&self, parsed: Vec<String>, checked: Vec<String>) {
        count(&self.counts, parsed, checked);
    }

    /// The package modules the command's front ends parsed, by path, once
    /// per parse, sorted: the hook the cache-hit tests read (never
    /// printed).
    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests only"))]
    pub(crate) fn parsed_modules(&self) -> Vec<String> {
        let mut out = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .parsed
            .clone();
        out.sort();
        out
    }

    /// The package modules the command's front ends checked from source,
    /// by path, once per check, sorted: a module listed twice was checked
    /// twice. A crate-visible hook for tests (`build_warm_identical`
    /// among them); never printed.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests only"))]
    pub(crate) fn checked_modules(&self) -> Vec<String> {
        let mut out = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .checked
            .clone();
        out.sort();
        out
    }

    /// This cache with every read bypassed, as `CHEBY_DUMP_DIR` makes it:
    /// every lookup misses and every result is still written (D-965).
    #[must_use]
    pub fn without_reads(mut self) -> Self {
        self.reads = false;
        self
    }

    /// The store.
    #[must_use]
    pub const fn store(&self) -> &cache::Store {
        &self.store
    }

    /// The lookup log.
    #[must_use]
    pub const fn log(&self) -> &cache::CacheLog {
        &self.log
    }

    /// Ends the command's use of the cache: writes the lookup log, trims
    /// the store when `trim` (at most once a day, D-961; the commands that
    /// may trim are `cheby check` and `cheby test`), and drops the store,
    /// which deletes a temporary one (D-959). Call it before the process
    /// exits on every path. A trim that fails is skipped: a later command
    /// trims instead, and no output depends on it.
    ///
    /// # Errors
    ///
    /// The log's I/O error. The store is dropped either way.
    pub fn finish(self, trim: bool) -> Result<(), cache::StoreError> {
        self.finish_at(trim, std::time::SystemTime::now())
    }

    /// [`Cache::finish`] with the trim's clock at `now`. Every write the
    /// store queued is in place or skipped before the trim runs, so the
    /// trim never misses an index or an entry still queued (D-961,
    /// D-1138); the trim keeps the blobs a recently used
    /// package index names.
    pub(crate) fn finish_at(
        self,
        trim: bool,
        now: std::time::SystemTime,
    ) -> Result<(), cache::StoreError> {
        let logged = self.log.finish();
        self.store.flush();
        if trim {
            let _ = self.store.trim_keeping_indexed(now);
        }
        drop(self.store);
        logged
    }
}

/// A failure that is not a diagnostic about the program, such as an I/O
/// error. It is printed as a plain `error:` line without a code
/// (D-442).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    message: String,
}

impl Error {
    #[must_use]
    pub const fn new(message: String) -> Self {
        Self { message }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The message for an [`Ice`] that carries this error on: without the
    /// prefix of an internal error, which the `Ice` gets back when it
    /// becomes an [`Error`] again.
    pub(crate) fn ice_message(&self) -> &str {
        self.message
            .strip_prefix(ICE_PREFIX)
            .unwrap_or(&self.message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<PackageError> for Error {
    fn from(e: PackageError) -> Self {
        Self::new(e.message().to_owned())
    }
}

/// What an internal compiler error's message starts with (D-464).
const ICE_PREFIX: &str = "internal compiler error: ";

/// An internal compiler error is a tool error (D-464).
impl From<Ice> for Error {
    fn from(ice: Ice) -> Self {
        Self::new(format!("{ICE_PREFIX}{}", ice.message()))
    }
}

impl From<JitError> for Error {
    fn from(e: JitError) -> Self {
        match e {
            JitError::Codegen(cheby_codegen_clif::CodegenError::Ice(ice)) => ice.into(),
            JitError::Codegen(e) => Self::new(format!("internal compiler error: {e}")),
            other @ (JitError::Host(_) | JitError::UnresolvedSymbols(_) | JitError::Runtime(_)) => {
                Self::new(other.to_string())
            }
        }
    }
}

/// A package whose manifest is valid, with its parsed modules.
#[derive(Debug)]
pub struct Package {
    /// The package root, the directory of `cheby.toml`.
    pub root: PathBuf,
    pub manifest: Manifest,
    /// The modules, sorted by file path.
    pub modules: Vec<Module>,
    /// The packages it depends on, once [`dependencies`] loaded them.
    pub dependencies: dependencies::Dependencies,
}

/// One module of the package.
#[derive(Debug)]
pub struct Module {
    pub path: ModulePath,
    pub source: ParsedFile,
    /// The hashes of the file's bytes, computed when it was read.
    pub hashes: SourceHashes,
    /// Whether the file was parsed when the package was loaded: a warm
    /// `cheby check` leaves the modules the package index vouches for
    /// unparsed (D-962), and [`ParsedFile::syntax`] is then `None` with
    /// no syntax error.
    pub parsed: bool,
    /// The phase-A diagnostics of the file, which loading reported.
    pub syntax_diagnostics: Vec<Diagnostic>,
    /// Whether the module was made from an example in a doc comment
    /// (D-197): its names need no capability (D-2506, D-2690).
    pub example: bool,
}

/// The two hashes of a source file's bytes, both SipHash-1-3 with zero
/// keys, computed in one pass when the file is read (D-963): the 128-bit
/// one in the cache's front keys (D-956) and D-538's 64-bit one in
/// constant seeds. One value cannot serve both: D-538's hash is 64-bit,
/// and changing a seed's input would change constant maps' orders
/// (D-1130). Std's are computed when `cheby` is built
/// ([`std_lib::source_hashes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceHashes {
    /// SipHash-1-3 128, for cache keys.
    pub sip128: cache::Hash128,
    /// SipHash-1-3 64, `cheby_runtime::consteval::source_hash`, for
    /// constant seeds.
    pub sip64: u64,
}

impl SourceHashes {
    /// Both hashes of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            sip128: cache::Hash128::of(bytes),
            sip64: cheby_runtime::consteval::source_hash(bytes),
        }
    }
}

/// A source file after parsing.
#[derive(Debug)]
pub struct ParsedFile {
    /// The file in the source map; its path there is the display path,
    /// such as `src/web/router.cheby` (D-421).
    pub file: FileId,
    /// The syntax tree, or `None` if the file is not UTF-8 (E0001) and
    /// was not parsed.
    pub syntax: Option<SyntaxTree>,
    /// Whether the file has grammar errors (class G) or is not UTF-8.
    pub has_syntax_errors: bool,
}

/// The result of [`check`]: the files read and the diagnostics, sorted.
#[derive(Debug, Default)]
pub struct CheckOutput {
    pub sources: SourceMap,
    pub diagnostics: Vec<Diagnostic>,
    /// The modules of the package that were not checked past phase A,
    /// because they import a module with phase-A errors, directly or
    /// through others (D-1951), by path, sorted. Empty for a check that
    /// stopped as a whole or stopped nowhere.
    pub unchecked: Vec<String>,
    /// The message of an internal error in the run that checks the modules
    /// phase-A errors do not reach (D-1951): the diagnostics are then the
    /// phase-A ones alone, and the error is printed after them (D-464).
    pub internal: Option<String>,
    /// `--deny-warnings` (D-549): every warning counts and is rendered as
    /// an error.
    pub deny_warnings: bool,
    /// The platform of `cheby build --platform` when it is not the host's
    /// (D-2475): what the front end is asked for, like `deny_warnings`.
    pub(crate) platform: Option<Platform>,
    /// The examples in the package's doc comments, when `cheby test` asked
    /// for them (D-197).
    pub(crate) examples: examples::Examples,
}

/// The note on the first warning that `--deny-warnings` turns into an
/// error (D-549).
pub const DENIED_NOTE: &str = "warnings are denied by `--deny-warnings`";

impl CheckOutput {
    /// Whether any diagnostic is an error. Warnings alone do not fail a
    /// check (D-080), unless they are denied (D-549).
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.is_error() || self.deny_warnings)
    }

    /// The diagnostics in the layout of D-418, each followed by an empty
    /// line, with no summary (D-443).
    #[must_use]
    pub fn render(&self) -> String {
        self.render_with(Colors::Off)
    }

    /// Like [`CheckOutput::render`], with color escapes if `colors` is
    /// [`Colors::On`]. With `--deny-warnings` each warning is rendered as
    /// an error with its own code, `error[W0002]: …`, and the first one
    /// has the note [`DENIED_NOTE`] (D-549).
    #[must_use]
    pub fn render_with(&self, colors: Colors) -> String {
        render_diagnostics(&self.diagnostics, &self.sources, colors, self.deny_warnings)
    }

    /// The note that names the modules the later phases left out
    /// (D-1951), with its line break: `note: 2 modules were not checked,
    /// because they import a module with syntax errors: app, app::server`.
    /// `None` when no module was left out.
    #[must_use]
    pub fn unchecked_note(&self) -> Option<String> {
        /// How many modules the note names.
        const NAMED: usize = 6;
        let count = self.unchecked.len();
        let subject = match count {
            0 => return None,
            1 => "1 module was not checked, because it imports".to_owned(),
            _ => format!("{count} modules were not checked, because they import"),
        };
        let mut names = self
            .unchecked
            .iter()
            .take(NAMED)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if count > NAMED {
            names = format!("{names} and {} more", count.saturating_sub(NAMED));
        }
        Some(format!(
            "note: {subject} a module with syntax errors: {names}\n"
        ))
    }

    /// The diagnostics as JSON Lines, one line each (`--format json`,
    /// D-1944). With `--deny-warnings` a warning's severity is `error`
    /// and the first one has the note [`DENIED_NOTE`], as in the text
    /// form (D-549).
    #[must_use]
    pub fn render_json(&self) -> String {
        let mut out = String::new();
        let mut noted = false;
        for diagnostic in &self.diagnostics {
            if self.deny_warnings && diagnostic.severity() == Severity::Warning {
                let mut denied = diagnostic.clone();
                if !noted {
                    denied.notes.push(DENIED_NOTE.to_owned());
                    noted = true;
                }
                out.push_str(&cheby_diag::render_json(
                    &denied,
                    &self.sources,
                    Severity::Error,
                ));
            } else {
                out.push_str(&cheby_diag::render_json(
                    diagnostic,
                    &self.sources,
                    diagnostic.severity(),
                ));
            }
        }
        out
    }
}

/// Renders `diagnostics` in the layout of D-418, each followed by an
/// empty line. With `deny_warnings`, each warning is rendered as an error
/// with its own code and the first one gets the note [`DENIED_NOTE`]
/// (D-549). The REPL renders its entries' diagnostics with it too.
#[must_use]
pub fn render_diagnostics(
    diagnostics: &[Diagnostic],
    sources: &SourceMap,
    colors: Colors,
    deny_warnings: bool,
) -> String {
    let mut out = String::new();
    let mut noted = false;
    for diagnostic in diagnostics {
        if deny_warnings && diagnostic.severity() == Severity::Warning {
            let mut denied = diagnostic.clone();
            if !noted {
                denied.notes.push(DENIED_NOTE.to_owned());
                noted = true;
            }
            out.push_str(&as_error(&render_with(&denied, sources, colors)));
        } else {
            out.push_str(&render_with(diagnostic, sources, colors));
        }
        out.push('\n');
    }
    out
}

/// A rendered warning as an error with the same code (D-549): its header
/// `warning[W…]` becomes `error[W…]`, and with colors the warning's style
/// becomes the error's (the header and the primary labels). Rendered text
/// never holds an escape of its own (control characters are shown as
/// pictures), so the style sequences are the renderer's.
fn as_error(rendered: &str) -> String {
    /// The renderer's SGR sequences for the two severities.
    const WARNING_STYLE: &str = "\x1b[1;93m";
    const ERROR_STYLE: &str = "\x1b[1;91m";
    let (style, rest) = match rendered.strip_prefix(WARNING_STYLE) {
        Some(rest) => (ERROR_STYLE, rest),
        None => ("", rendered),
    };
    let body = rest.strip_prefix(Severity::Warning.as_str()).map_or_else(
        || rest.to_owned(),
        |after| format!("{}{after}", Severity::Error.as_str()),
    );
    format!("{style}{body}").replace(WARNING_STYLE, ERROR_STYLE)
}

/// What `cheby check` checks (D-282).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckOptions {
    /// `--target`: check the code as it runs on this target only, so the
    /// cross-target check reports E0067 only for it (D-550). `None` checks
    /// every target of the manifest.
    pub target: Option<Target>,
    /// `--deny-warnings`: warnings are errors (D-549).
    pub deny_warnings: bool,
}

/// The stack of each worker thread of the build: as large as the command
/// thread's (D-601), since a worker runs the same recursive passes. Only
/// address space is reserved up front.
const WORKER_STACK_SIZE: usize = 256 << 20;

/// Registers the runtime archive embedded in `cheby` (D-2115), which
/// `cheby build` writes into the cache and links when `CHEBY_RT_ARCHIVE`
/// names none (D-2116).
pub fn embed_runtime_archive(bytes: &'static [u8]) {
    cheby_link::archive::set_embedded(bytes);
}

/// The formatters for debuggers (D-2481).
pub use cheby_link::debuggers;
/// The `lld` embedded in `cheby` with the feature `bundled-linker`
/// (D-2599).
pub use cheby_link::linker::Embedded as EmbeddedLinker;

/// Registers the `lld` embedded in `cheby` (D-2599), which `cheby build`
/// writes into the cache under its hash and links with when `CHEBY_LLD`
/// names none (D-2600, D-2601).
pub fn embed_linker(lld: EmbeddedLinker) {
    cheby_link::linker::set_embedded(lld);
}

/// Builds the worker pool that the build graph and code generation run on
/// (rayon's global pool, D-263), with `jobs` threads, or the available
/// parallelism when `None` (`-j`/`--jobs`, D-551). Called once per
/// process, before any build; output never depends on the number of
/// threads (D-264). A second call with the same number of threads is a
/// no-op.
///
/// # Errors
///
/// A tool error when the pool cannot be built, or when it already exists
/// with another number of threads.
pub fn configure_jobs(jobs: Option<NonZeroUsize>) -> Result<(), Error> {
    let threads = jobs.map_or_else(available_parallelism, NonZeroUsize::get);
    let built = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .stack_size(WORKER_STACK_SIZE)
        .thread_name(|index| format!("cheby-worker-{index}"))
        .build_global();
    match built {
        Ok(()) => Ok(()),
        Err(_) if rayon::current_num_threads() == threads => Ok(()),
        Err(e) => Err(Error::new(format!(
            "cannot start {threads} worker threads: {e} (the pool has {})",
            rayon::current_num_threads()
        ))),
    }
}

/// This process's ID, which names temporary files. WASI has none, and the
/// browser build of the compiler is the only process that uses its files
/// (the playground spike), so it is 0 there.
/// The directory for temporary files: `std::env::temp_dir`, which WASI
/// lacks, so there `TMPDIR`, else `/tmp`, which the host provides (the
/// playground spike).
#[must_use]
pub fn temp_dir() -> PathBuf {
    #[cfg(target_family = "wasm")]
    return std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    #[cfg(not(target_family = "wasm"))]
    std::env::temp_dir()
}

pub(crate) fn process_id() -> u32 {
    #[cfg(target_family = "wasm")]
    return 0;
    #[cfg(not(target_family = "wasm"))]
    std::process::id()
}

/// The number of threads the system can run in parallel, 1 if unknown.
fn available_parallelism() -> usize {
    std::thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

/// The package root for a command run in `start`: `start` itself or the
/// nearest ancestor that holds a `cheby.toml`.
#[must_use]
pub fn find_package_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join(MANIFEST_FILE).is_file())
        .map(Path::to_path_buf)
}

/// Checks the package at `root` without producing artifacts (D-282): every
/// implemented front-end phase. Any phase-A error (manifest, discovery,
/// lexing, parsing, validation) stops the later phases, so they never see
/// a broken tree (D-452); warnings do not.
///
/// # Errors
///
/// Returns an [`Error`] for failures that are not diagnostics, such as an
/// unreadable file or an internal compiler error.
pub fn check(root: &Path) -> Result<CheckOutput, Error> {
    check_with(root, &CheckOptions::default())
}

/// [`check`] with the options of `cheby check`: `--target` narrows the
/// package's targets to one (D-550), and `--deny-warnings` makes warnings
/// errors, so constants are not evaluated after one (D-549).
///
/// # Errors
///
/// As [`check`], and a tool error "the package does not target `js`"
/// when the manifest's `targets` lack the selected target (D-550).
pub fn check_with(root: &Path, options: &CheckOptions) -> Result<CheckOutput, Error> {
    check_inner(Origin::Package(root), *options, None)
}

/// [`check_with`] through the build cache, as `cheby check` runs it: the
/// package's modules are looked up in `cache` and their front records
/// written (D-955, D-965). The output is byte for byte the cacheless one
/// (D-268).
///
/// # Errors
///
/// As [`check_with`].
pub fn check_cached(
    root: &Path,
    options: &CheckOptions,
    cache: &Cache,
) -> Result<CheckOutput, Error> {
    check_inner(Origin::Package(root), *options, Some(cache))
}

/// [`check_cached`] for a single file (D-1949): the file is the one module
/// of a package with a synthetic manifest.
///
/// # Errors
///
/// As [`check_with`], and an [`Error`] for a file that cannot be read.
pub fn check_file_cached(
    file: &SingleFile,
    options: &CheckOptions,
    cache: &Cache,
) -> Result<CheckOutput, Error> {
    check_inner(Origin::File(file), *options, Some(cache))
}

/// [`prepare_run_cached`] for a single file (D-1949), whose `main` runs.
///
/// # Errors
///
/// As [`prepare_run`], and an [`Error`] for a file that cannot be read.
pub fn prepare_run_file_cached(
    file: &SingleFile,
    options: RunOptions,
    cache: &Cache,
) -> Result<Prepared, Error> {
    prepare_run_inner(Origin::File(file), options, Some(cache))
}

fn check_inner(
    origin: Origin<'_>,
    options: CheckOptions,
    cache: Option<&Cache>,
) -> Result<CheckOutput, Error> {
    let mut out = CheckOutput {
        deny_warnings: options.deny_warnings,
        ..CheckOutput::default()
    };
    let front = front_end_for(
        origin,
        frontend::Mode::Check,
        options.target,
        &mut out,
        cache,
    )?;
    if matches!(origin, Origin::File(_)) {
        // W0005 is about uses elsewhere in a package, which a single file
        // has none of: the language server leaves it out too (D-1371).
        out.diagnostics
            .retain(|d| d.code != codes::UNUSED_PACKAGE_ITEM);
    }
    out.sources.sort(&mut out.diagnostics);
    // Every constant of the package is evaluated (D-459, D-534), but only
    // when the front end reported no error, so constant evaluation never
    // sees an ill-typed program. Unresolved native symbols are not
    // reported (D-532); a constant that calls one is E0077.
    // A compiler without native code evaluates them through the JS back end
    // (D-2448, D-2458).
    let Some((front, _)) = front.filter(|_| !out.has_errors()) else {
        return Ok(out);
    };
    let failed = match js::consteval::evaluator() {
        Some(evaluator) => js::check_constants(origin.root(), &front, &out, cache, evaluator)?,
        None => backend::build(&front, &out.sources, backend::Roots::Constants, false)?.map(drop),
    };
    if let Err(diagnostics) = failed {
        report_back_end(&mut out, diagnostics);
    }
    Ok(out)
}

/// Phase A only: loads, parses and validates the package. Kept for
/// syntax-level regression tests.
///
/// # Errors
///
/// Returns an [`Error`] for failures that are not diagnostics.
pub fn check_syntax(root: &Path) -> Result<CheckOutput, Error> {
    let mut out = CheckOutput::default();
    load_package(root, &mut out.sources, &mut out.diagnostics)?;
    out.sources.sort(&mut out.diagnostics);
    Ok(out)
}

/// Phase A, then, without errors, the front end (D-452). Returns the
/// checked package if the front end ran, with the package name.
fn front_end<'a>(
    root: impl Into<Origin<'a>>,
    mode: frontend::Mode,
    out: &mut CheckOutput,
) -> Result<Option<(frontend::Frontend, String)>, Error> {
    front_end_for(root, mode, None, out, None)
}

/// [`front_end`] for one target of the package, or for all of them
/// (D-550): the selected target replaces the manifest's `targets`, so the
/// cross-target check and the constants' target sets see only it. With a
/// cache, the package's modules are looked up and written (D-955); a
/// front end that skipped checking its hits again
/// ([`frontend::Frontend::complete`]) reported an error, and is returned
/// as `None`, so nothing lowers it.
fn front_end_for<'a>(
    root: impl Into<Origin<'a>>,
    mode: frontend::Mode,
    target: Option<Target>,
    out: &mut CheckOutput,
    cache: Option<&Cache>,
) -> Result<Option<(frontend::Frontend, String)>, Error> {
    let family = match mode {
        frontend::Mode::Check => cache::index::CommandFamily::Check,
        frontend::Mode::Build | frontend::Mode::StdTests => cache::index::CommandFamily::Build,
    };
    front_end_family(root, mode, family, target, out, cache, None)
}

/// [`front_end_for`] for a command `family` (D-962): with a cache, the
/// package index of the root and the family is read first, and in
/// `cheby check` the modules it vouches for are not parsed. A front end
/// that must start again ([`frontend::Stop::Restart`]) is run once more
/// from the start, every module parsed and every hit decoded at its lookup.
/// `warm` is `Some` for `cheby run`, `cheby test` and `cheby build`
/// (D-1250), with whether the command prints the reuse report, the
/// `--module` path and the profile: their front end checks only what their
/// build needs, every package module in release
/// ([`crate::warm_keys`]); `None` checks every module, as a command that
/// starts again after its build wanted a hit's body does.
fn front_end_family<'a>(
    root: impl Into<Origin<'a>>,
    mode: frontend::Mode,
    family: cache::index::CommandFamily,
    target: Option<Target>,
    out: &mut CheckOutput,
    cache: Option<&Cache>,
    warm: Option<(bool, Option<&str>, Profile)>,
) -> Result<Option<(frontend::Frontend, String)>, Error> {
    let origin: Origin<'a> = root.into();
    let deny_warnings = out.deny_warnings;
    let platform = out.platform;
    let index_key = cache.map(|cache| {
        // A single file has an index of its own, under its own path.
        let root = origin.key_path();
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        cache::index::PackageIndex::key(&root, family, cache.store.build_id())
    });
    // A bad, stale or missing index is ignored (D-962).
    let index_span = phases::span(phases::Phase::Index);
    let index: Option<(cache::index::PackageIndex, Vec<u8>)> = cache
        .filter(|cache| cache.reads)
        .zip(index_key)
        .and_then(|(cache, key)| cache.store.get_hint(&key).ok().flatten())
        .and_then(|bytes| cache::index::PackageIndex::decode(&bytes).map(|index| (index, bytes)));
    drop(index_span);
    // D-1250 (K4d, N9): `cheby run`, `cheby test` and `cheby build` check
    // only what their build needs, under the kind and MIR options it reads.
    // An invalid option checks every module: the build reports it, as
    // before. `cheby build` reads `cheby run`'s code records (D-914), so
    // its misses are decided as `cheby run`'s are, over its own package
    // index (D-962). D-1285.
    let build = match (mode, warm) {
        (frontend::Mode::Build, Some((reuse, main, profile)))
            if matches!(
                family,
                cache::index::CommandFamily::Run
                    | cache::index::CommandFamily::Test
                    | cache::index::CommandFamily::Build
                    | cache::index::CommandFamily::Js
            ) =>
        {
            backend::mir_options_for(profile, platform)
                .ok()
                .map(|mir| warm_keys::WarmBuild {
                    mir,
                    reuse,
                    tests: family == cache::index::CommandFamily::Test,
                    main,
                })
        }
        _ => None,
    };
    let examples = out.examples.wanted;
    for lazy in [true, false] {
        let attempt = phases::attempt();
        *out = CheckOutput {
            deny_warnings,
            platform,
            examples: examples::Examples::wanting(examples),
            ..CheckOutput::default()
        };
        let use_ = cache
            .zip(index_key)
            .map(|(cache, index_key)| frontend::CacheUse {
                cache,
                index: index.as_ref(),
                index_key,
                lazy,
                build,
                dependencies: dependencies::are_cached(),
                proofs: false,
            });
        match front_end_once(origin, mode, target, out, use_)? {
            Attempt::Done(result) => return Ok(result),
            Attempt::Again if lazy => attempt.restarted(),
            Attempt::Again => break,
        }
    }
    Err(Ice::new("a front end started again twice").into())
}

/// The `compile_fail` examples of the package, by generated module, that
/// compile for `target` after all (D-197). They are checked in a run of their
/// own, since their errors must not stop the package's.
pub(crate) fn compiling_examples(
    origin: Origin<'_>,
    target: Target,
) -> Result<std::collections::BTreeSet<ModulePath>, Error> {
    let mut out = CheckOutput {
        examples: examples::Examples::wanting(examples::Wanted::Failing),
        ..CheckOutput::default()
    };
    front_end_once(origin, frontend::Mode::Build, Some(target), &mut out, None)?;
    Ok(out.examples.compiling(&out.diagnostics))
}

/// How one run of a front end ended.
#[expect(
    clippy::large_enum_variant,
    reason = "one value per command, moved out at once"
)]
enum Attempt {
    /// With its result: the front end, or `None` when it did not run to
    /// the end (phase-A errors, a manifest that cannot be used).
    Done(Option<(frontend::Frontend, String)>),
    /// It must start again ([`frontend::Stop::Restart`]).
    Again,
}

/// One run of [`front_end_family`].
fn front_end_once(
    origin: Origin<'_>,
    mode: frontend::Mode,
    target: Option<Target>,
    out: &mut CheckOutput,
    cache: Option<frontend::CacheUse<'_>>,
) -> Result<Attempt, Error> {
    // `cheby check` leaves modules unparsed, and so do a warm `cheby run`
    // and `cheby test` (D-1250), which check only what their build needs;
    // `--reuse-report` and every other command check every module (D-1132).
    let vouched = cache
        .filter(|use_| {
            use_.lazy
                && (mode == frontend::Mode::Check
                    || (mode == frontend::Mode::Build && use_.build.is_some_and(|b| !b.reuse)))
        })
        .and_then(|use_| use_.index)
        .map(|(index, _)| index);
    let skip = |path: &ModulePath, hash: cache::Hash128| {
        vouched.is_some_and(|index| {
            index
                .get(&path.to_string())
                .is_some_and(|entry| entry.source == hash)
        })
    };
    let root = origin.root();
    let package = match origin {
        Origin::Package(root) => {
            load_package_skipping(root, &mut out.sources, &mut out.diagnostics, &skip)?
        }
        Origin::File(file) => Some(load_single(
            file,
            &mut out.sources,
            &mut out.diagnostics,
            &skip,
        )?),
    };
    let Some(mut package) = package else {
        return Ok(Attempt::Done(None));
    };
    if let Some(target) = target {
        if !package.manifest.targets.contains(target) {
            return Err(Error::new(format!(
                "the package does not target `{target}`"
            )));
        }
        package.manifest.targets = Targets::only(target);
    }
    package.dependencies = dependencies::load(
        root,
        &package.manifest,
        package.manifest.targets,
        &mut out.sources,
        &mut out.diagnostics,
        &|path, hash| dependencies::are_cached() && skip(path, hash),
    )?;
    if let Some(platform) = out.platform {
        refuse_native(&package, platform)?;
    }
    // The root's grants against what its git packages declare (D-2499).
    // They read manifests only, so they are reported after the front end,
    // whose errors they neither stop nor hide (D-2736).
    let warn = grants::warns(&package.manifest, &package.dependencies, &out.diagnostics);
    let grant_diagnostics = grants::check(&package.manifest, &package.dependencies, warn);
    let mut dependency_files = package.dependencies.file_set();
    // The proof files of the package and its dependencies (D-2538, D-2551).
    let proved = if mode == frontend::Mode::Build && matches!(origin, Origin::Package(_)) {
        proof_sources(root, &package)
    } else {
        Vec::new()
    };
    let cache = cache.map(|use_| frontend::CacheUse {
        proofs: !proved.is_empty(),
        ..use_
    });
    // The examples in doc comments, for `cheby test` (D-197). A warning in
    // one is not the package's, as one in a dependency is not.
    let mut examples = std::mem::take(&mut out.examples);
    examples.add_to(&mut package, &mut out.sources, &mut out.diagnostics, &skip)?;
    dependency_files.extend(examples.file_set());
    out.examples = examples;
    // Only phase-A errors stop the front end (D-452); a phase-A warning
    // denied by `--deny-warnings` does not, so the later phases still
    // report theirs, and the command fails after them (D-621).
    if out.diagnostics.iter().any(Diagnostic::is_error) {
        // The front end, which would replay the phase-A diagnostics of the
        // modules the index let go unparsed, does not run: start again,
        // parsing every module, so the output is a cold check's (D-268,
        // D-965; D-1133). Only the error path pays.
        let dependencies = package.dependencies.packages.iter();
        let mut modules = package
            .modules
            .iter()
            .chain(dependencies.flat_map(|d| &d.modules));
        if vouched.is_some() && modules.any(|module| !module.parsed) {
            return Ok(Attempt::Again);
        }
        check_clean_modules(package, mode, out);
        out.diagnostics.extend(grant_diagnostics);
        return Ok(Attempt::Done(None));
    }
    let name = package.manifest.name.clone();
    let Some(mut front) =
        frontend::run_cached(package, mode, &mut out.sources, &mut out.diagnostics, cache)?
    else {
        return Ok(Attempt::Again);
    };
    // A dependency's warnings are not its user's (D-1868).
    dependencies::drop_warnings(&dependency_files, &mut out.diagnostics);
    out.diagnostics.extend(grant_diagnostics);
    if !front.complete {
        return Ok(Attempt::Done(None));
    }
    if !proved.is_empty() && !out.diagnostics.iter().any(Diagnostic::is_error) {
        let target = target.unwrap_or(Target::Native);
        let stale = proofs::apply(&mut front, proved, target, &mut out.sources)?;
        out.diagnostics.extend(stale);
    }
    Ok(Attempt::Done(Some((front, name))))
}

/// Refuses a build for `platform`, which is not the host's, when `package` or
/// a dependency has native code (D-2477): only the host's C compiler
/// compiles it, for the host. It is asked before any C source is compiled.
///
/// # Errors
///
/// The tool error, which names the first such package.
fn refuse_native(package: &Package, platform: Platform) -> Result<(), Error> {
    let own = std::iter::once(&package.manifest);
    let others = package.dependencies.packages.iter().map(|d| &d.manifest);
    let native = own
        .chain(others)
        .find(|manifest| manifest.native.as_ref().is_some_and(|n| !n.is_empty()));
    match native {
        Some(manifest) => Err(Error::new(format!(
            "package `{}` has native code, which is built only for the platform that `cheby` runs \
             on, not for `{platform}`",
            manifest.name
        ))),
        None => Ok(()),
    }
}

/// The packages of the build at `root` that have a proof file and a
/// `[verify]` table to read it by, the root package's first.
fn proof_sources(root: &Path, package: &Package) -> Vec<proofs::Source> {
    let own = std::iter::once((
        package.manifest.name.clone(),
        &package.manifest,
        root.to_owned(),
    ));
    let others = package
        .dependencies
        .packages
        .iter()
        .map(|d| (d.identity.clone(), &d.manifest, d.root.clone()));
    own.chain(others)
        .filter(|(_, _, root)| root.join(proofs::PROOFS_FILE).is_file())
        .filter_map(|(identity, manifest, root)| {
            Some(proofs::Source {
                identity,
                name: manifest.name.clone(),
                root,
                verify: manifest.verify.clone()?,
            })
        })
        .collect()
}

/// The later phases for the modules that phase-A errors do not reach
/// (D-1951), as the language server reports them for a file that never
/// parsed (D-1357). Each module of the package with a phase-A error enters
/// the front end as an empty module, so no later phase sees a broken tree
/// (D-452). The diagnostics of the modules that import one, directly or
/// through others, are dropped, since they would come from the empty
/// module, and those modules are named in [`CheckOutput::unchecked`]. Every
/// other module's diagnostics join `out`, but W0005, which is about uses
/// in the whole package.
///
/// Nothing is added when something else than a module of the package has
/// an error, such as the manifest, the discovery of modules or a
/// dependency, or when every module has one: the phase-A errors are then
/// the whole report, as before. An internal error of this run adds nothing
/// either, and is kept in [`CheckOutput::internal`], so that the phase-A
/// errors are still printed, and the internal error after them.
fn check_clean_modules(mut package: Package, mode: frontend::Mode, out: &mut CheckOutput) {
    let broken = |module: &Module| module.syntax_diagnostics.iter().any(Diagnostic::is_error);
    let in_modules: usize = package
        .modules
        .iter()
        .map(|module| {
            module
                .syntax_diagnostics
                .iter()
                .filter(|d| d.is_error())
                .count()
        })
        .sum();
    let errors = out.diagnostics.iter().filter(|d| d.is_error()).count();
    if in_modules != errors || package.modules.iter().all(broken) {
        return;
    }
    let mut stubs = std::collections::BTreeSet::new();
    for module in &mut package.modules {
        if !broken(module) {
            continue;
        }
        let mut none = Vec::new();
        let empty = out
            .sources
            .file(module.source.file)
            .map(|file| file.path().to_owned())
            .and_then(|display| parse_file(&mut out.sources, &display, Vec::new(), &mut none).ok());
        let Some(empty) = empty else {
            out.internal = Some(
                Error::from(Ice::new(
                    "a module with phase-A errors has no empty stand-in",
                ))
                .message()
                .to_owned(),
            );
            return;
        };
        stubs.insert(empty.file);
        module.source = empty;
        module.hashes = SourceHashes::of(&[]);
        module.parsed = true;
        module.syntax_diagnostics = none;
    }
    let dependency_files = package.dependencies.file_set();
    let mut later = Vec::new();
    let front = match frontend::run(package, mode, &mut out.sources, &mut later) {
        Ok(front) => front,
        Err(error) => {
            out.internal = Some(error.message().to_owned());
            return;
        }
    };
    let held = front.importers_of(&stubs);
    let example_files = out.examples.file_set();
    dependencies::drop_warnings(&dependency_files, &mut later);
    later.retain(|d| {
        // Both are about uses in the whole package, and the empty modules
        // have none (D-2688).
        d.code != codes::UNUSED_PACKAGE_ITEM
            && d.code != codes::UNUSED_CAPABILITY
            && d.primary_span()
                .is_some_and(|span| !stubs.contains(&span.file) && !held.contains(&span.file))
    });
    out.diagnostics.extend(later);
    let mut unchecked: Vec<String> = front
        .modules
        .iter()
        .filter(|(_, info)| {
            // The modules of doc examples are not the user's.
            info.file
                .is_some_and(|file| held.contains(&file) && !example_files.contains(&file))
        })
        .map(|(_, info)| info.path.to_string())
        .collect();
    unchecked.sort();
    out.unchecked = unchecked;
}

/// What `cheby run` runs (D-137, D-286).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOptions {
    /// The module whose `main` runs, such as `my_app::tools::migrate`; the
    /// root module if `None`.
    pub module_path: Option<String>,
    /// The program's arguments (D-347).
    pub args: Vec<String>,
    /// `--deny-warnings`: a warning stops the run before anything is
    /// compiled (D-549).
    pub deny_warnings: bool,
    /// `--reuse-report`: the build also gives the reuse report
    /// ([`Program::reuse_report`], D-717).
    pub reuse_report: bool,
    /// `--release`: the program is compiled in the release profile; debug
    /// by default.
    pub profile: Profile,
}

/// The outcome of [`prepare_run`].
#[derive(Debug)]
pub enum Prepared {
    /// The package has errors; nothing was compiled.
    CompileFailed(CheckOutput),
    /// The program is compiled and ready to run.
    Ready(Box<Program>),
}

/// A compiled program: the JIT that holds its code, and its entry.
pub struct Program {
    output: CheckOutput,
    /// Holds the code; dropping it frees the code.
    jit: Jit,
    /// `main`'s entry, compiled into `jit`.
    entry: cheby_mir::EntryKind,
    config: RunConfig,
    /// The text of `--reuse-report`, empty without the flag.
    reuse_report: String,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program")
            .field("output", &self.output)
            .field("jit", &self.jit)
            .field("config", &self.config)
            .field("reuse_report", &self.reuse_report)
            .finish_non_exhaustive()
    }
}

impl Program {
    /// The warnings of the build, to print before the program runs.
    #[must_use]
    pub const fn output(&self) -> &CheckOutput {
        &self.output
    }

    /// The reuse report of `--reuse-report` (D-717), to print to standard
    /// error after the warnings and before the program runs: one line per
    /// candidate, each with its newline, sorted; empty without the flag.
    #[must_use]
    pub fn reuse_report(&self) -> &str {
        &self.reuse_report
    }

    /// Runs `main` and returns the exit status (§10.10, D-182): 0, 1 when
    /// `main` returns `Err` or output fails, 101 after a panic, and in
    /// debug builds 102 when objects leak (D-458).
    ///
    /// # Errors
    ///
    /// An [`Error`] if the runtime cannot run the entry.
    pub fn run(self) -> Result<i32, Error> {
        let _main = phases::span(phases::Phase::Main);
        Ok(self.jit.entry(self.entry)?.run_main(self.config)?)
    }

    /// Chooses what happens to the fibers left when `main` has returned
    /// (D-073, D-708): [`AtExit::Teardown`] unless set. Only `cheby run`,
    /// whose process exits next, asks for [`AtExit::Freeze`], and only in
    /// a build without the leak check (D-797).
    pub const fn set_at_exit(&mut self, at_exit: AtExit) {
        self.config.at_exit = at_exit;
    }
}

/// The outcome of [`run`].
#[derive(Debug)]
pub enum RunResult {
    CompileFailed(CheckOutput),
    Ran { output: CheckOutput, exit: i32 },
}

/// Checks and compiles the package at `root` for `cheby run`.
///
/// # Errors
///
/// A tool error (D-464) if the module path is malformed, names no module
/// of the package, or names a module without `main`, and an [`Error`] for
/// internal failures.
pub fn prepare_run(root: &Path, options: RunOptions) -> Result<Prepared, Error> {
    prepare_run_inner(Origin::Package(root), options, None)
}

/// [`prepare_run`] through the build cache, as `cheby run` runs it (D-955,
/// D-965); what it prints and runs is the cacheless build's (D-268).
///
/// # Errors
///
/// As [`prepare_run`].
pub fn prepare_run_cached(
    root: &Path,
    options: RunOptions,
    cache: &Cache,
) -> Result<Prepared, Error> {
    prepare_run_inner(Origin::Package(root), options, Some(cache))
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the public entry points' options, moved in as before D-1250's second attempt"
)]
fn prepare_run_inner(
    origin: Origin<'_>,
    options: RunOptions,
    cache: Option<&Cache>,
) -> Result<Prepared, Error> {
    // D-1250: a warm run checks only what its build needs; a build that
    // then wants a hit's body starts again with every module checked.
    match prepare_run_once(origin, &options, cache, Some(options.reuse_report)) {
        Err(Restart::Again(mark)) => {
            rollback_log(cache, mark);
            prepare_run_once(origin, &options, cache, None).map_err(Restart::into_error)
        }
        other => other.map_err(Restart::into_error),
    }
}

/// How many lines `cache`'s log holds before a warm attempt (D-1250), so a
/// restart drops the attempt's lines (D-1135: only the run that finished
/// is logged).
pub(crate) fn log_mark(cache: Option<&Cache>) -> Option<usize> {
    phases::begin_attempt();
    cache.map(|cache| cache.log.mark())
}

/// Drops the lines `cache`'s log recorded after `mark` ([`log_mark`]).
pub(crate) fn rollback_log(cache: Option<&Cache>, mark: Option<usize>) {
    phases::attempt_restarted();
    if let (Some(cache), Some(mark)) = (cache, mark) {
        cache.log.rollback(mark);
    }
}

/// Why a warm command's attempt ended without a result (D-1250).
pub(crate) enum Restart {
    /// The build wanted the body of a module the front end did not check:
    /// start again with every module checked, the log back at the mark.
    Again(Option<usize>),
    /// Any other failure.
    Failed(Error),
}

impl Restart {
    pub(crate) fn into_error(self) -> Error {
        match self {
            Self::Again(_) => Ice::new("a warm build wanted a body after a full check").into(),
            Self::Failed(error) => error,
        }
    }
}

impl From<Error> for Restart {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<JitError> for Restart {
    fn from(error: JitError) -> Self {
        Self::Failed(error.into())
    }
}

/// One attempt of [`prepare_run_inner`], `warm` as
/// [`front_end_family`]'s.
fn prepare_run_once(
    origin: Origin<'_>,
    options: &RunOptions,
    cache: Option<&Cache>,
    warm: Option<bool>,
) -> Result<Prepared, Restart> {
    let options = options.clone();
    let mark = log_mark(cache);
    let mut out = CheckOutput {
        deny_warnings: options.deny_warnings,
        ..CheckOutput::default()
    };
    let front = front_end_family(
        origin,
        frontend::Mode::Build,
        cache::index::CommandFamily::Run,
        None,
        &mut out,
        cache,
        warm.map(|reuse| (reuse, options.module_path.as_deref(), options.profile)),
    )?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok(Prepared::CompileFailed(out));
    };
    let path = match &options.module_path {
        Some(text) => parse_module_path(text)
            .ok_or_else(|| Error::new(format!("`{text}` is not a module path")))?,
        // D-1855: only a program has a default entry point.
        None if front.package_kind == Kind::Library => {
            return Err(Error::new(format!(
                "package `{package}` is a library, so `cheby run` needs the path of a module \
                 with `main`"
            ))
            .into());
        }
        None => ModulePath::root(&package),
    };
    let module = front
        .local_module(&path)
        .ok_or_else(|| Error::new(format!("there is no module `{path}` in this package")))?;
    let main = front
        .main_of(module)
        .ok_or_else(|| Error::new(format!("module `{path}` has no `main` function")))?;
    // E0053 for a native symbol nothing defines (D-532) and the
    // constant-evaluation errors of the constants `main` reaches (D-535)
    // stop the run.
    let built = match backend::build_reporting(
        &front,
        &out.sources,
        backend::Roots::Main(main),
        false,
        options.reuse_report,
        options.profile,
    ) {
        Err(_) if warm.is_some() && front.wanted_body() => return Err(Restart::Again(mark)),
        built => built?,
    };
    let (jit, reuse_report) = match built {
        Ok(built) => (built.jit, built.reuse_report.unwrap_or_default()),
        Err(diagnostics) => {
            report_back_end(&mut out, diagnostics);
            return Ok(Prepared::CompileFailed(out));
        }
    };
    let entry = cheby_mir::EntryKind::Main(main.def);
    // Fails now, before anything runs, if the thunk was not compiled.
    jit.entry(entry)?;
    // `env::program_name()` is the package's name under `cheby run`, so
    // usage messages are the same on every machine and for every module
    // path that is run (D-369).
    // The root package's `[runtime]` stacks (D-660); the runtime rounds
    // them up to its page size (D-796).
    let config = RunConfig {
        args: options.args,
        program_name: package,
        root_stack_size: stack_bytes(front.main_stack),
        fiber_stack: stack_bytes(front.fiber_stack),
        ..RunConfig::default()
    };
    Ok(Prepared::Ready(Box::new(Program {
        output: out,
        jit,
        entry,
        config,
        reuse_report,
    })))
}

/// Checks, compiles and runs the package at `root` (G3). Warnings are in
/// the result; [`prepare_run`] gives them before the program runs.
///
/// # Errors
///
/// As [`prepare_run`] and [`Program::run`].
pub fn run(root: &Path, options: RunOptions) -> Result<RunResult, Error> {
    match prepare_run(root, options)? {
        Prepared::CompileFailed(output) => Ok(RunResult::CompileFailed(output)),
        Prepared::Ready(mut program) => {
            let output = std::mem::take(&mut program.output);
            let exit = program.run()?;
            Ok(RunResult::Ran { output, exit })
        }
    }
}

/// The times of [`bench_build`], and the size of what it built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BenchTimings {
    /// Loading, parsing and checking the package and the std modules it
    /// reaches.
    pub front_end: Duration,
    /// Lowering every function of the package to MIR and compiling it with
    /// the JIT.
    pub back_end: Duration,
    /// The bytes of machine code the JIT defined (D-718).
    pub code_bytes: u64,
    /// The reference-count operations, `dup` and `drop` statements, of
    /// every MIR unit compiled (D-718).
    pub rc_ops: u64,
}

/// Checks the package at `dir` and generates code for every function of
/// it, running nothing (D-247 "checks and generates code"; I1, plan
/// §8.5). A hidden entry for `cargo xtask bench-compile`.
///
/// # Errors
///
/// An [`Error`] when the package has errors, the back end cannot build
/// it (with the codes), or for internal failures.
pub fn bench_build(dir: &Path) -> Result<BenchTimings, Error> {
    let start = Instant::now();
    let mut out = CheckOutput::default();
    let front = front_end(dir, frontend::Mode::Build, &mut out)?;
    let front_end_time = start.elapsed();
    out.sources.sort(&mut out.diagnostics);
    let Some((front, _)) = front.filter(|_| !out.has_errors()) else {
        return Err(Error::new(format!(
            "the benchmark project has errors:\n{}",
            out.render()
        )));
    };
    let start = Instant::now();
    let built = backend::build(&front, &out.sources, backend::Roots::AllFunctions, false)?;
    let back_end = start.elapsed();
    let built = match built {
        Ok(built) => built,
        Err(diagnostics) => {
            out.diagnostics = diagnostics;
            return Err(Error::new(format!(
                "the back end cannot build the benchmark project:\n{}",
                out.render()
            )));
        }
    };
    Ok(BenchTimings {
        front_end: front_end_time,
        back_end,
        code_bytes: built.jit.code_stats().code_bytes,
        rc_ops: built.rc_ops.unwrap_or(0),
    })
}

/// A `[runtime]` stack size (D-660) as the runtime takes it: bytes, which
/// the manifest kept within 1 MiB to 16 GiB; on a target whose addresses
/// cannot hold it, the largest size, which the runtime clamps.
pub(crate) fn stack_bytes(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

/// `a::b::c` as a module path, if every segment is non-empty.
pub(crate) fn parse_module_path(text: &str) -> Option<ModulePath> {
    let mut segments = text.split("::");
    let first = segments.next().filter(|s| !s.is_empty())?;
    let mut path = ModulePath::root(first);
    for segment in segments {
        if segment.is_empty() {
            return None;
        }
        path = path.child(segment);
    }
    Some(path)
}

/// The MIR that running the root module's `main` compiles, after
/// reference counting (D1): the units of the modules it needs, in build
/// order, with the items reachable from `main` (D-510), then the entry
/// unit. Empty if the package has errors or if the root module has no
/// `main`.
///
/// # Errors
///
/// An [`Error`] for internal failures.
pub fn dump_mir(root: &Path) -> Result<(CheckOutput, String), Error> {
    let mut out = CheckOutput::default();
    let units = units_for_dump(root, &mut out)?;
    let mut text = Vec::with_capacity(units.len());
    for unit in &units {
        text.push(cheby_mir::dump(unit)?);
    }
    Ok((out, text.join("\n")))
}

/// The CLIF of every function [`dump_mir`] shows, before Cranelift's
/// compilation, each preceded by its symbol and the symbols it references.
/// Empty whenever [`dump_mir`] is.
///
/// # Errors
///
/// An [`Error`] for internal failures.
pub fn dump_clif(root: &Path) -> Result<(CheckOutput, String), Error> {
    let mut out = CheckOutput::default();
    let front = front_end(root, frontend::Mode::Build, &mut out)?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok((out, String::new()));
    };
    let Some(main) = front
        .local_module(&ModulePath::root(&package))
        .and_then(|m| front.main_of(m))
    else {
        return Ok((out, String::new()));
    };
    match backend::build(&front, &out.sources, backend::Roots::Main(main), true)? {
        Ok(mut built) => Ok((out, built.jit.take_clif().join("\n"))),
        Err(diagnostics) => {
            report_back_end(&mut out, diagnostics);
            Ok((out, String::new()))
        }
    }
}

fn units_for_dump(root: &Path, out: &mut CheckOutput) -> Result<Vec<cheby_mir::MirModule>, Error> {
    let front = front_end(root, frontend::Mode::Build, out)?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok(Vec::new());
    };
    let main = front
        .local_module(&ModulePath::root(&package))
        .and_then(|m| front.main_of(m));
    let Some(main) = main else {
        return Ok(Vec::new());
    };
    Ok(backend::lower_program(&front, &out.sources, main)?)
}

/// Adds the back end's diagnostics (E0053, the constant-evaluation
/// errors) after the front end's, which are already sorted (warnings
/// only, since errors stop before the back end).
fn report_back_end(out: &mut CheckOutput, mut diagnostics: Vec<Diagnostic>) {
    out.sources.sort(&mut diagnostics);
    out.diagnostics.extend(diagnostics);
}

/// One `.cheby` file that `cheby check`, `cheby run` and `cheby test` take
/// in place of a package (D-1949): the only module of a package with a
/// synthetic manifest, as the language server's single-file mode has it
/// (D-1371). It imports std alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SingleFile {
    /// The file, an absolute path.
    pub path: PathBuf,
    /// How diagnostics name it: the path as the user wrote it, with `/`,
    /// or `<stdin>`.
    pub display: String,
}

/// The name of a single file's synthetic package and of its one module
/// (D-1477): `env::program_name()` while it runs, and the module path in
/// its tests' names.
pub const SINGLE_PACKAGE: &str = "script";

/// What a command works on: a package, by its root, or a single file.
#[derive(Clone, Copy, Debug)]
pub enum Origin<'a> {
    Package(&'a Path),
    File(&'a SingleFile),
}

impl<'a> From<&'a Path> for Origin<'a> {
    fn from(root: &'a Path) -> Self {
        Self::Package(root)
    }
}

impl<'a> From<&'a PathBuf> for Origin<'a> {
    fn from(root: &'a PathBuf) -> Self {
        Self::Package(root)
    }
}

impl<'a> Origin<'a> {
    /// The package root, or the directory of a single file.
    fn root(self) -> &'a Path {
        match self {
            Self::Package(root) => root,
            Self::File(file) => file.path.parent().unwrap_or_else(|| Path::new("")),
        }
    }

    /// The path that names the origin in the build cache's package index.
    fn key_path(self) -> &'a Path {
        match self {
            Self::Package(root) => root,
            Self::File(file) => &file.path,
        }
    }
}

/// The package of a single file (D-1949): the synthetic manifest, and the
/// file as the root module, read and parsed as a package's module is.
fn load_single(
    file: &SingleFile,
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
    skip: &(dyn Fn(&ModulePath, cache::Hash128) -> bool + Sync),
) -> Result<Package, Error> {
    let manifest = session::synthetic_manifest(SINGLE_PACKAGE, sources, diagnostics)?;
    let root = file.path.parent().unwrap_or_else(|| Path::new(""));
    let name = file
        .path
        .file_name()
        .ok_or_else(|| Error::new(format!("`{}` is not a file", file.display)))?;
    let module = cheby_package::ModuleFile {
        path: ModulePath::root(SINGLE_PACKAGE),
        file: PathBuf::from(name),
        display: file.display.clone(),
    };
    let modules = frontend::read_modules(root, vec![module], sources, diagnostics, skip)?;
    Ok(Package {
        root: root.to_path_buf(),
        manifest,
        modules,
        dependencies: dependencies::Dependencies::default(),
    })
}

/// The name of the package at `root`, when its manifest can be read.
#[must_use]
pub fn package_name(root: &Path) -> Option<String> {
    let mut sources = SourceMap::new();
    Manifest::load(root, &mut sources, &mut Vec::new())
        .ok()
        .flatten()
        .map(|manifest| manifest.name)
}

/// Reads the manifest, discovers the modules and parses each one. Every
/// file read is added to `sources`; problems with the program are pushed
/// to `diagnostics`, unsorted. Returns `None` if the manifest cannot be
/// used, in which case no module is read.
///
/// # Errors
///
/// Returns an [`Error`] for failures that are not diagnostics.
pub fn load_package(
    root: &Path,
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<Package>, Error> {
    load_package_skipping(root, sources, diagnostics, &|_, _| false)
}

/// [`load_package`], leaving unparsed every module whose path and source
/// hash `skip` accepts ([`Module::parsed`]).
fn load_package_skipping(
    root: &Path,
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
    skip: &(dyn Fn(&ModulePath, cache::Hash128) -> bool + Sync),
) -> Result<Option<Package>, Error> {
    let Some(manifest) = Manifest::load(root, sources, diagnostics)? else {
        return Ok(None);
    };
    let files = cheby_package::discover(root, &manifest.name, diagnostics)?;
    // Read, parsed and validated in parallel (D-263); file ids and
    // diagnostics follow the order of `files` (D-264).
    let modules = frontend::read_modules(root, files, sources, diagnostics, skip)?;
    Ok(Some(Package {
        root: root.to_path_buf(),
        manifest,
        modules,
        dependencies: dependencies::Dependencies::default(),
    }))
}

/// Adds the file `path` with contents `bytes` to `sources`, then parses
/// it and validates it: fully if it has no grammar error, and otherwise
/// only with the token-level checks. A file that is not
/// UTF-8 is reported (E0001, §2.1) and not parsed; `sources` gets its
/// lossy decoding for the snippet.
///
/// # Errors
///
/// Returns an [`Error`] if the file is too large for the source map.
pub fn parse_file(
    sources: &mut SourceMap,
    path: &str,
    bytes: Vec<u8>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<ParsedFile, Error> {
    let too_large = |_| Error::from(PackageError::too_large(path));
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) => {
            let at = e.utf8_error().valid_up_to();
            let lossy = String::from_utf8_lossy(e.as_bytes()).into_owned();
            let file = sources.add_file(path, lossy).map_err(too_large)?;
            // The valid prefix is the same in the lossy text, and the bad
            // bytes became one U+FFFD there.
            let start = TextSize::try_from(at).unwrap_or(TextSize::MAX);
            let range = TextRange::at(
                start,
                TextSize::try_from('\u{fffd}'.len_utf8()).unwrap_or(1),
            );
            diagnostics.push(
                Diagnostic::new(codes::INVALID_UTF8, "source file is not valid UTF-8")
                    .with_primary(Span::new(file, range), "this byte is not valid UTF-8")
                    .with_help("save the file as UTF-8"),
            );
            return Ok(ParsedFile {
                file,
                syntax: None,
                has_syntax_errors: true,
            });
        }
    };
    let text: Arc<str> = Arc::from(text);
    let file = sources
        .add_file(path, Arc::clone(&text))
        .map_err(too_large)?;
    Ok(parse_text(file, text, diagnostics))
}

/// Parses and validates `text`, the contents of `file`, as [`parse_file`]
/// says.
pub(crate) fn parse_text(
    file: FileId,
    text: Arc<str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> ParsedFile {
    let parse = cheby_syntax::parse(file, text);
    let (tree, errors) = parse.into_parts();
    let has_syntax_errors = errors.iter().any(Diagnostic::is_error);
    diagnostics.extend(errors);
    // Validation assumes the shapes the grammar allows. On a tree with
    // grammar errors it reports noise next to the real error, such as a
    // short tuple for an unclosed `(`, so only its token-level checks run
    // there (D-425). They do not depend on the tree's shape. Words such as
    // `if` and `return` that cause a grammar error are explained by a help
    // on that error; names are checked later, by name resolution.
    if has_syntax_errors {
        diagnostics.extend(cheby_syntax::validate_tokens(&tree));
    } else {
        diagnostics.extend(cheby_syntax::validate(&tree));
    }
    ParsedFile {
        file,
        syntax: Some(tree),
        has_syntax_errors,
    }
}

#[cfg(test)]
mod alone_tests;
#[cfg(test)]
mod analysis_tests;
#[cfg(test)]
mod aot_tests;
#[cfg(test)]
mod borrowing_tests;
#[cfg(test)]
mod build_cache_tests;
#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod code_record_repl_tests;
#[cfg(test)]
mod code_record_tests;
#[cfg(test)]
mod dropped_tests;
#[cfg(test)]
mod failures_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod linker_tests;
#[cfg(test)]
mod load_set_tests;
#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod phases_tests;
#[cfg(test)]
mod positions_tests;
#[cfg(test)]
mod reads_tests;
#[cfg(test)]
mod reuse_replay_tests;
#[cfg(test)]
mod seal_tests;
#[cfg(test)]
mod std_cache_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod whole_tests;
