//! The `cheby` binary: every command of spec §13.1 (D-031).
//!
//! Commands that are not implemented yet report the milestone that brings
//! them and exit with status 1. Flag spellings are informative (§13).
//!
//! - `--deny-warnings` on `check`, `build`, `run`, `test` and `repl`
//!   renders every warning as an error with its own code and fails the
//!   command with status 1; `build` then links nothing, and `run` and
//!   `test` run nothing (D-549).
//! - `cheby build [module_path] [--target native|js] [--platform PLATFORM]
//!   [-o PATH]` builds an executable for the host, or for the platform that
//!   the flag names (D-937, D-2475), linked with `lld` against the runtime
//!   archive next to `cheby`, which `cargo build -p cheby_rt_exe` builds
//!   (D-929), or the platform's pack, which a released `cheby` fetches once
//!   (D-2476), or `CHEBY_PACKS` names (D-3184); with `--target js` it
//!   writes a directory of ES modules (D-2255).
//! - `cheby run --target js [--host node|bun]` runs the program on a
//!   JavaScript host from `PATH` (D-2260).
//! - `cheby check --target native|js` checks the code as it runs on that
//!   target only (D-550).
//! - `-j N`/`--jobs N`, global, sets the number of worker threads of the
//!   build, by default the available parallelism (D-551).
//! - `cheby fmt [--check] [PATH…]` formats the package's sources, the
//!   given files, or standard input for `-` (D-1031).
//! - `cheby new <name>` creates a package in the working directory
//!   (D-1032, [`mod@new`]).
//! - `cheby lsp` serves the language server over stdio until `exit` or
//!   the end of input (§13.11, [`cheby_lsp::run`]). It starts the worker
//!   pool as the commands that build do, and passes this binary's build ID
//!   and its own path, for the server's child jobs (D-1349). The status is
//!   0 after `shutdown` and 1 before it (D-1377). A hidden `--stdio` flag
//!   is accepted and ignored, since clients add it.
//!
//! - `cheby test` takes the flags of property tests (D-1831): `--seed N`
//!   or `--seed random`, which draws a seed from the host and prints
//!   `note: seed N` before the first test (D-1807, D-1980), `--cases N`
//!   (D-1809), `--no-failure-file` and `--prune-failures` (D-1828,
//!   D-1829). A value out of range, and the last two together, are usage
//!   errors with status 2, and `--prune-failures` on a file is a tool
//!   error (D-1976).
//!
//! - `cheby completions <shell>` prints the script that turns completion
//!   of `cheby` on in a shell, and the script runs `cheby` for the
//!   candidates of each Tab (D-1958, [`complete`]).
//! - `cheby self update` replaces a released `cheby` with another release
//!   (D-2122, [`mod@self_update`]).
//! - `cheby verify [module_path…] [--check] [--mutate]` reads `[verify]`,
//!   checks the package and readies Z3 from its mirror; the prover comes
//!   later in M6 (§13.14, D-2709, [`mod@verify`]).
//! - `--watch` on `check`, `run` and `test` runs the command again after
//!   each change of its sources, until Ctrl-C (D-3289, [`mod@watch`]).
//! - `cheby --version` prints the version that the build script stamped:
//!   with the commit and its date in a release, `(dev)` otherwise
//!   (D-2117). With the feature `bundled-runtime`, the runtime archive is
//!   embedded and registered as the command starts (D-2115), and with
//!   `bundled-linker` so is `lld` (D-2472, D-2599).
//!
//! Diagnostics go to stderr in the layout of D-418. Errors that are not
//! about the program, such as a missing `cheby.toml`, are `error:` lines
//! without a code (D-442). Exit status: 0 on success, 1 on any
//! error. `cheby run` exits with the program's status (§10.10, D-182): 0,
//! 1 when `main` returns `Err`, 101 after a panic, and in debug builds of
//! the toolchain 102 when objects leak (D-458).
//!
//! Diagnostics, tool errors and clap's help and usage errors are colored
//! as the global `--color` flag and the environment decide ([`color`]).
//! Color only adds escapes: the text is the same. Panic reports of a
//! running program stay plain (D-449).

mod build_id;
mod color;
mod complete;
mod guide;
mod new;
mod self_update;
mod single;
mod verify;
mod watch;

use std::io::{IsTerminal as _, Write as _};
use std::num::NonZeroUsize;
use std::process::ExitCode;

use cheby_diag::Colors;
use cheby_runtime::entry::AtExit;
use clap::{CommandFactory as _, FromArgMatches as _, Parser, Subcommand, ValueEnum};

use crate::color::ColorWhen;

// The executables' allocator, the same code for `cheby` (D-890).
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
#[path = "../../cheby_rt_exe/src/global.rs"]
mod global;

/// The global allocator of the toolchain and of the programs it runs:
/// runtime objects are allocated through it (`cheby_runtime::alloc`).
/// Sanitizer builds keep the system allocator, which the sanitizers
/// intercept (D-721).
#[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
#[global_allocator]
static GLOBAL: global::Mimalloc = global::Mimalloc;
// Sanitizer builds still depend on mimalloc; this keeps cargo's
// `unused_dependencies` lint quiet in them.
#[cfg(any(cheby_sanitize = "address", cheby_sanitize = "thread"))]
use libmimalloc_sys as _;

#[derive(Debug, Parser)]
#[command(name = "cheby", version = env!("CHEBY_VERSION"), about = "The Cheby toolchain")]
struct Cli {
    /// When to color diagnostics, errors and help
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "WHEN",
        default_value_t = ColorWhen::Auto
    )]
    color: ColorWhen,
    /// Number of worker threads for the build; defaults to the available parallelism
    #[arg(short = 'j', long, global = true, value_name = "N")]
    jobs: Option<NonZeroUsize>,
    /// How diagnostics, tool errors and test results are written (D-1944)
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "FORMAT",
        default_value_t = Format::Text
    )]
    format: Format,
    #[command(subcommand)]
    command: Command,
}

/// The value of `--format` (D-1944).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum Format {
    /// The layout of §13.8, for people
    #[default]
    Text,
    /// One JSON object per line, for tools
    Json,
}

/// The largest whole number that JS holds exactly, 2⁵³−1, `int::max_safe`:
/// the bound of `cheby test --seed` and `--cases` (D-037, D-1980).
const MAX_SAFE: i64 = 9_007_199_254_740_991;

/// The value of `cheby test --seed` (D-1807).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seed {
    /// `--seed random`: one from the host, printed before the first test.
    Random,
    /// `--seed N`, from 0 to [`MAX_SAFE`].
    Fixed(i64),
}

/// Reads `--seed`: `random`, or a whole number from 0 to [`MAX_SAFE`],
/// read as an `i64` reads it, a sign and leading zeros included (D-2011).
/// Any other value is a usage error whose message, after clap's
/// `invalid value '…' for '--seed <N|random>': `, says what is accepted
/// (D-1980, D-2002).
fn parse_seed(text: &str) -> Result<Seed, String> {
    if text == "random" {
        return Ok(Seed::Random);
    }
    text.parse::<i64>()
        .ok()
        .filter(|seed| (0..=MAX_SAFE).contains(seed))
        .map(Seed::Fixed)
        .ok_or_else(|| format!("expected `random` or a whole number from 0 to {MAX_SAFE}"))
}

/// Reads `--cases`: a whole number from 1 to [`MAX_SAFE`]. Any other
/// value, one too large for an `i64` or not a number at all included, is a
/// usage error with the range's message, `<value> is not in
/// 1..=9007199254740991`, after clap's `invalid value '…' for
/// '--cases <N>': ` (D-1980, D-2002).
fn parse_cases(text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .ok()
        .filter(|cases| (1..=MAX_SAFE).contains(cases))
        .ok_or_else(|| format!("{text} is not in 1..={MAX_SAFE}"))
}

/// A seed for `--seed random` from the host's randomness, drawn as
/// `generic::process_seed` draws the hash seed and cut to [`MAX_SAFE`]
/// (D-1807, D-1980).
fn random_seed() -> i64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(0x7365_6564_2d63_6865);
    let bits = hasher.finish() & MAX_SAFE.unsigned_abs();
    i64::try_from(bits).unwrap_or_default()
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a package (D-097)
    New {
        /// Package name, a lower-case identifier
        name: String,
        /// Create a library, which other packages can depend on (D-1872)
        #[arg(long)]
        library: bool,
        /// Leave out `AGENTS.md`, the guide for coding agents (D-1952)
        #[arg(long)]
        no_guide: bool,
        /// Leave out `docs/`, where `cheby doc` writes pages that GitHub Pages can publish
        /// (D-2443)
        #[arg(long)]
        no_docs: bool,
    },
    /// Type-check the package without producing artifacts (D-282)
    Check {
        /// A `.cheby` file to check without a package, or `-` for the source on standard
        /// input (D-1949)
        #[arg(value_name = "FILE", add = clap_complete::ArgValueCompleter::new(complete::files))]
        file: Option<String>,
        /// Check the code as it runs on this target only (D-550)
        #[arg(long, value_enum)]
        target: Option<Target>,
        /// Treat every warning as an error (D-549)
        #[arg(long)]
        deny_warnings: bool,
        /// Apply the sure fixes of the diagnostics to the package's files and check again
        /// (D-1945)
        #[arg(long)]
        fix: bool,
        /// Check again after each change of the sources, until Ctrl-C (D-3289)
        #[arg(long, conflicts_with = "fix")]
        watch: bool,
    },
    /// Compile a module's `main` into an executable for `native` (AOT) or `js` (D-006, D-937)
    Build {
        /// Module path, such as `my_app::tools::migrate`; defaults to the root module
        #[arg(add = clap_complete::ArgValueCandidates::new(complete::modules))]
        module_path: Option<String>,
        /// Target to build for; `native` when the manifest allows it
        #[arg(long, value_enum)]
        target: Option<Target>,
        /// Platform to build an executable for, written to `build/<platform>/`; without it the
        /// one that `cheby` runs on (D-2475)
        #[arg(long, value_enum)]
        platform: Option<Platform>,
        /// Write the executable to PATH instead of `build/native/<name>`, or for `js` the directory
        /// of modules instead of `build/js/<name>/` (D-2255)
        #[arg(short = 'o', value_name = "PATH")]
        output: Option<std::path::PathBuf>,
        /// For `js`: write one module, `build/js/<name>.mjs`, instead of a directory (D-2256)
        #[arg(long)]
        bundle: bool,
        /// For `js` with `--bundle`: shorten the names and the text of the module (D-2257)
        #[arg(long)]
        minify: bool,
        /// For `js` with `--release`: write source maps to `build/js/<name>.maps/`; a debug build
        /// has them beside its modules (D-2259)
        #[arg(long)]
        source_maps: bool,
        /// Treat every warning as an error and link nothing after one (D-549)
        #[arg(long)]
        deny_warnings: bool,
        /// Build with the release profile, which optimizes the program as a whole; the output
        /// path does not change
        #[arg(long)]
        release: bool,
        /// For `native`: write full debug info, the inlined calls and, without `--release`, the
        /// parameters and locals with their types; line tables are always written, on Windows into
        /// a PDB beside the executable (D-2644). `cheby debugger-script --help` tells what a
        /// debugger needs
        #[arg(long)]
        debug_info: bool,
    },
    /// Compile with the JIT, or for `js` start a JavaScript host, and run a module's `main` (D-137)
    Run {
        /// Module path, such as `my_app::tools::migrate`; defaults to the root module. A
        /// `.cheby` file, or `-` for the source on standard input, runs without a package
        /// (D-1949)
        #[arg(value_name = "MODULE_PATH|FILE", add = clap_complete::ArgValueCompleter::new(complete::modules_or_files))]
        module_path: Option<String>,
        /// Target to run on; `native` when the manifest allows it (D-2261)
        #[arg(long, value_enum)]
        target: Option<Target>,
        /// JavaScript host of `--target js`, found on `PATH`; `node` without it (D-2260)
        #[arg(long, value_enum)]
        host: Option<Host>,
        /// Treat every warning as an error and run nothing after one (D-549)
        #[arg(long)]
        deny_warnings: bool,
        /// Print to stderr, before the program runs, where reuse in place happens or not and why (D-717)
        #[arg(long)]
        reuse_report: bool,
        /// Compile with the release profile, which optimizes the program as a whole
        #[arg(long)]
        release: bool,
        /// Run again after each change of the sources, until Ctrl-C; a program that still runs is
        /// stopped first (D-3289)
        #[arg(long)]
        watch: bool,
        /// Arguments passed to the program, after `--`
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Start an interactive session (§13.5)
    Repl {
        /// Treat every warning as an error (D-549)
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Run `test` blocks (§13.6, D-541)
    Test {
        /// Only run tests whose full name, `<module path> "<test name>"`, contains this text.
        /// A `.cheby` file runs its own tests without a package, and the filter may follow it
        /// (D-1949)
        #[arg(value_name = "FILTER|FILE", add = clap_complete::ArgValueCompleter::new(complete::tests_or_files))]
        filter: Option<String>,
        /// The filter, after a file
        #[arg(value_name = "FILTER", add = clap_complete::ArgValueCompleter::new(complete::file_tests))]
        file_filter: Option<String>,
        /// Only run the tests of this module and its submodules, such as `my_app::util`
        #[arg(
            long,
            value_name = "PATH",
            add = clap_complete::ArgValueCandidates::new(complete::modules)
        )]
        module: Option<String>,
        /// Treat every warning as an error and run no test after one (D-549)
        #[arg(long)]
        deny_warnings: bool,
        /// Print to stderr, before the tests run, where reuse in place happens or not and why
        /// (D-717); a test build may infer other borrowing than `cheby run`, so its report can
        /// differ (D-779, D-813)
        #[arg(long)]
        reuse_report: bool,
        /// Compile the tests with the release profile, which optimizes the program as a whole
        #[arg(long)]
        release: bool,
        /// Write a line only for the tests that fail, and drop the output of those that pass
        /// (D-1946)
        #[arg(long)]
        report_failures_only: bool,
        /// The seed of the properties' cases, a whole number from 0 to 2^53-1, 0 by default;
        /// `random` takes one from the host and prints it (D-1807, D-1980)
        #[arg(
            long,
            value_name = "N|random",
            value_parser = parse_seed,
            allow_negative_numbers = true,
            add = clap_complete::ArgValueCandidates::new(complete::seeds)
        )]
        seed: Option<Seed>,
        /// The number of cases of a property that sets none, from 1 to 2^53-1, 100 by default
        /// (D-1809)
        #[arg(
            long,
            value_name = "N",
            value_parser = parse_cases,
            allow_negative_numbers = true
        )]
        cases: Option<i64>,
        /// Neither read nor write `cheby.failures` (D-1828)
        #[arg(long)]
        no_failure_file: bool,
        /// Remove the stale entries of `cheby.failures` after the tests run (D-1829)
        #[arg(long, conflicts_with = "no_failure_file")]
        prune_failures: bool,
        /// Target to run the tests on: `native`, or `js` when `cheby.toml` leaves `native` out
        /// (D-2260, D-2261)
        #[arg(long)]
        target: Option<Target>,
        /// JavaScript host of `--target js`, found on `PATH`; `node` without it (D-2260)
        #[arg(long)]
        host: Option<Host>,
        /// Run the tests again after each change of the sources, until Ctrl-C (D-3289)
        #[arg(long)]
        watch: bool,
    },
    /// Format source files (§13.7, D-1031)
    Fmt {
        /// List the files that would change and exit with 1 if any would, writing nothing
        #[arg(long)]
        check: bool,
        /// Files to format, `-` for standard input to standard output; by default every
        /// `.cheby` file under the package's `src/`
        #[arg(value_name = "PATH", add = clap_complete::ArgValueCompleter::new(complete::files))]
        paths: Vec<std::path::PathBuf>,
    },
    /// Run the language server over stdio (§13.11)
    Lsp {
        /// Accepted and ignored: clients that pass it mean this server's only transport
        #[arg(long, hide = true)]
        stdio: bool,
    },
    /// Prove the contracts of the modules that `[verify]` names, with Z3 (§13.14)
    Verify {
        /// Verified modules to prove, such as `my_app::billing`; all of them by default
        #[arg(value_name = "MODULE_PATH", add = clap_complete::ArgValueCandidates::new(complete::modules))]
        modules: Vec<String>,
        /// Write nothing, and exit with 1 when `cheby.proofs` would change (D-2571)
        #[arg(long)]
        check: bool,
        /// Look for weak contracts: change each proved body in small ways, one at a time, write
        /// nothing, and exit with 1 when a changed body still proves (D-2672)
        #[arg(long)]
        mutate: bool,
        /// Prove the pairs of the standard library that this toolchain embeds, whose
        /// `cheby.proofs` is in DIR: `cargo xtask verify-std` runs it (D-3043)
        #[arg(long, value_name = "DIR", hide = true, conflicts_with = "modules")]
        std: Option<std::path::PathBuf>,
    },
    /// Look an API up as text; without a path, write the package's HTML documentation (§13.10)
    Doc {
        /// A module, such as `std::list`, an item, such as `list::map`, or a name to search
        /// for, in std, the package and its dependencies (D-1947)
        #[arg(add = clap_complete::ArgValueCompleter::new(complete::doc_paths))]
        path: Option<String>,
        /// Write the pages to DIR instead of `[doc] output` of `cheby.toml` or `build/doc`
        /// (D-2441)
        #[arg(short = 'o', value_name = "DIR", conflicts_with = "path")]
        output: Option<std::path::PathBuf>,
        /// Show the pages in the browser
        #[arg(long, conflicts_with = "path")]
        open: bool,
    },
    /// Add a git dependency to the manifest and lockfile (§13.4)
    Add {
        /// Git URL, such as `https://github.com/example/cheby-json`
        url: String,
        /// Tag to depend on; the newest release by default
        #[arg(long, conflicts_with = "rev")]
        tag: Option<String>,
        /// Commit to depend on
        #[arg(long)]
        rev: Option<String>,
        /// Key of the dependency; the package's own name by default
        #[arg(long)]
        name: Option<String>,
    },
    /// Re-resolve tags and refresh the lockfile (§13.4)
    Update,
    /// Download what the lockfile names (§13.4)
    Fetch,
    /// List what each package of the build declares, and how the grants cover it (§13.4)
    Capabilities,
    /// Print the guide for coding agents, which `cheby new` writes as `AGENTS.md` (D-1952)
    Guide,
    /// Print the script that shows Cheby's values in a debugger (D-3221)
    ///
    /// An executable built with `cheby build --debug-info` brings the script with it: for
    /// Linux to gdb, for macOS to lldb, and for Windows to its debuggers. Print it where a
    /// debugger does not take it from there, such as lldb on Linux:
    ///
    ///   cheby debugger-script lldb > ~/cheby.py
    ///   echo 'command script import ~/cheby.py' >> ~/.lldbinit
    ///
    /// cdb and `WinDbg` refuse a breakpoint on a line that has code in more than one place, as most
    /// lines have. Type this before the first breakpoint of a session (D-3260):
    ///
    ///   dx @$debuggerRootNamespace.Debugger.Settings.EngineInitialization.ResolveAmbiguousBreakpoints = true
    #[command(verbatim_doc_comment)]
    DebuggerScript {
        /// The debugger to print the script for
        #[arg(value_enum)]
        debugger: Debugger,
    },
    /// Explain a diagnostic code such as `E0012` (D-420)
    Explain {
        /// Diagnostic code, such as `E0012` or `W0003`
        #[arg(add = clap_complete::ArgValueCandidates::new(complete::codes))]
        code: String,
    },
    /// Print the script that turns on completion of `cheby` in a shell (D-1958)
    ///
    /// Source the script when the shell starts, so that it always fits this `cheby`:
    ///
    ///   bash        eval "$(cheby completions bash)"
    ///   zsh         source <(cheby completions zsh)
    ///   fish        cheby completions fish | source
    ///   elvish      eval (cheby completions elvish | slurp)
    ///   powershell  cheby completions powershell | Out-String | Invoke-Expression
    #[command(verbatim_doc_comment)]
    Completions {
        /// The shell to print the script for
        #[arg(value_enum)]
        shell: complete::Shell,
    },
    /// Manage this `cheby` itself (D-2122)
    #[command(name = "self")]
    Itself {
        #[command(subcommand)]
        command: SelfCommand,
    },
    // The language server's child process (D-1349, D-1410): back-end facts
    // as one JSON document on stdout. Hidden, and not a stable interface:
    // the server runs it from its own path (`cheby_lsp::child`).
    #[command(name = "__backend", hide = true)]
    Backend(BackendArgs),
}

/// The debuggers that `cheby debugger-script` prints a script for (D-3221).
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Debugger {
    /// A Python script for `source` or `~/.gdbinit`
    Gdb,
    /// The same Python script, for `command script import` or `~/.lldbinit`
    Lldb,
    /// The natvis file for Visual Studio, `WinDbg` and cdb
    Natvis,
}

/// The subcommands of `cheby self` (D-2122).
#[derive(Debug, Subcommand)]
enum SelfCommand {
    /// Replace this `cheby` with the newest release of its channel, or the one a flag names
    Update {
        /// The newest stable release
        #[arg(long, conflicts_with_all = ["nightly", "version"])]
        stable: bool,
        /// The newest nightly
        #[arg(long, conflicts_with = "version")]
        nightly: bool,
        /// That stable release, such as `0.1.0`
        #[arg(long, value_name = "VERSION")]
        version: Option<String>,
    },
}

/// The arguments of the hidden `__backend` command, as the language server
/// passes them (`cheby_lsp::child`).
#[derive(Debug, clap::Args)]
struct BackendArgs {
    #[arg(long)]
    schema: u32,
    #[arg(long)]
    root: std::path::PathBuf,
    #[arg(long, value_enum)]
    target: Option<Target>,
    #[arg(long)]
    want: String,
    #[arg(long, default_value_t = cheby_lsp::child::MAX_TEXT)]
    max_text: usize,
    #[arg(long, num_args = 2, value_names = ["MODULE", "ITEM"])]
    mir: Option<Vec<String>>,
}

impl From<BackendArgs> for cheby_lsp::child::Args {
    fn from(args: BackendArgs) -> Self {
        Self {
            schema: args.schema,
            root: args.root,
            target: args.target.map(Into::into),
            want: args.want,
            max_text: args.max_text,
            // clap takes exactly two values.
            mir: args
                .mir
                .and_then(|values| <[String; 2]>::try_from(values).ok())
                .map(|[module, item]| (module, item)),
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Target {
    Native,
    Js,
}

impl From<Target> for cheby_driver::Target {
    fn from(target: Target) -> Self {
        match target {
            Target::Native => Self::Native,
            Target::Js => Self::Js,
        }
    }
}

/// The platforms of `cheby build --platform` (D-2475), under their names.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum Platform {
    #[value(name = "macos-aarch64")]
    MacosAarch64,
    #[value(name = "linux-x86_64")]
    LinuxX86_64,
    #[value(name = "linux-aarch64")]
    LinuxAarch64,
    #[value(name = "windows-x86_64")]
    WindowsX86_64,
    #[value(name = "windows-aarch64")]
    WindowsAarch64,
}

impl From<Platform> for cheby_driver::Platform {
    fn from(platform: Platform) -> Self {
        match platform {
            Platform::MacosAarch64 => Self::MacosAarch64,
            Platform::LinuxX86_64 => Self::LinuxX86_64,
            Platform::LinuxAarch64 => Self::LinuxAarch64,
            Platform::WindowsX86_64 => Self::WindowsX86_64,
            Platform::WindowsAarch64 => Self::WindowsAarch64,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Host {
    Node,
    Bun,
}

impl From<Host> for cheby_driver::Host {
    fn from(host: Host) -> Self {
        match host {
            Host::Node => Self::Node,
            Host::Bun => Self::Bun,
        }
    }
}

/// The stack of the thread that runs the command. Parts of the compiler
/// recurse over the source's structure, such as the decision trees of long
/// list patterns (about six frames per tested element), so the 8 MiB main
/// thread limits valid programs; this moves the limit far beyond realistic
/// sources. Only address space is reserved up front (D-601).
const COMMAND_STACK_SIZE: usize = 256 << 20;

/// The runtime archive embedded with the feature `bundled-runtime`
/// (D-2115), from the build script.
const RUNTIME_ARCHIVE: Option<&[u8]> = include!(concat!(env!("OUT_DIR"), "/runtime_archive.rs"));

/// The `lld` embedded with the feature `bundled-linker` (D-2472, D-2599),
/// from the build script.
const LINKER: Option<cheby_driver::EmbeddedLinker> =
    include!(concat!(env!("OUT_DIR"), "/linker.rs"));

/// The packs of the release that this `cheby` came with (D-3191), from the
/// build script; none in a build from source.
const PACKS: &[cheby_driver::packs::Pack] = include!(concat!(env!("OUT_DIR"), "/packs.rs"));

fn main() -> ExitCode {
    // Idle workers of the programs this process runs give memory back
    // through mimalloc's collect (D-2141).
    #[cfg(not(any(cheby_sanitize = "address", cheby_sanitize = "thread")))]
    cheby_runtime::alloc::set_idle_collect(global::collect);
    let command = std::thread::Builder::new()
        .name("cheby".to_owned())
        .stack_size(COMMAND_STACK_SIZE)
        .spawn(run_command);
    match command.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // The command thread panicked; the panic hook printed the report.
        Ok(Err(_)) => ExitCode::from(101),
        Err(e) => {
            eprintln!("error: cannot start the compiler's thread: {e}");
            ExitCode::FAILURE
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per command, each moving its arguments into its options"
)]
fn run_command() -> ExitCode {
    // A shell's request for candidates is answered before anything else,
    // and ends the run (D-1958).
    complete::answer(Cli::command);
    if let Some(archive) = RUNTIME_ARCHIVE {
        cheby_driver::embed_runtime_archive(archive);
    }
    if let Some(lld) = LINKER {
        cheby_driver::embed_linker(lld);
    }
    self_update::hold_packs(PACKS);
    self_update::sweep_released();
    let env = |name: &str| std::env::var_os(name);
    // clap prints help and usage errors while it parses, so its color is
    // set from a scan of the raw arguments first.
    let scanned = color::scan_flag(std::env::args_os()).unwrap_or_default();
    let matches = Cli::command()
        .color(color::clap_choice(color::forced(scanned, env)))
        .get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let colors = color::diagnostics(
        color::forced(cli.color, env),
        std::io::stderr().is_terminal(),
    );
    let out = Out {
        colors,
        format: cli.format,
    };
    if let Some((command, file)) = watch::asked(&cli.command) {
        return watch::watch(out, command, file);
    }
    // The commands that build start the worker pool first (D-551), and so
    // does the language server, whose analysis runs the front end on it.
    // `-j` is global, and the commands that build nothing ignore it (D-622).
    let builds = matches!(
        cli.command,
        Command::Check { .. }
            | Command::Build { .. }
            | Command::Run { .. }
            | Command::Repl { .. }
            | Command::Test { .. }
            | Command::Lsp { .. }
            | Command::Doc { .. }
            | Command::Verify { .. }
            | Command::Backend(_)
    );
    if builds && let Err(e) = cheby_driver::configure_jobs(cli.jobs) {
        return out.error(e.message());
    }
    match cli.command {
        Command::New {
            name,
            library,
            no_guide,
            no_docs,
        } => {
            let extras = new::Extras {
                guide: !no_guide,
                docs: !no_docs,
            };
            new(out, &name, kind(library), extras)
        }
        Command::Guide => print_text(guide::GUIDE),
        Command::DebuggerScript { debugger } => print_text(match debugger {
            Debugger::Gdb | Debugger::Lldb => cheby_driver::debuggers::PYTHON,
            Debugger::Natvis => cheby_driver::debuggers::NATVIS,
        }),
        Command::Check {
            file,
            target,
            deny_warnings,
            fix,
            ..
        } => check(
            out,
            file.as_deref(),
            cheby_driver::CheckOptions {
                target: target.map(Into::into),
                deny_warnings,
            },
            fix,
        ),
        Command::Build {
            module_path,
            target,
            platform,
            output,
            bundle,
            minify,
            source_maps,
            deny_warnings,
            release,
            debug_info,
        } => build(
            out,
            BuildArgs {
                module_path,
                target,
                platform: platform.map(Into::into),
                output,
                js: cheby_driver::JsOutput {
                    bundle,
                    minify,
                    source_maps,
                },
                deny_warnings,
                profile: profile(release),
                debug_info,
            },
        ),
        Command::Run {
            module_path,
            target,
            host,
            deny_warnings,
            reuse_report,
            release,
            args,
            ..
        } => {
            // A file stands where the module path does (D-1949).
            let (file, module_path) = match module_path {
                Some(arg) if single::names_file(&arg) => (Some(arg), None),
                other => (None, other),
            };
            run(
                out,
                file.as_deref(),
                (target, host),
                cheby_driver::RunOptions {
                    module_path,
                    args,
                    deny_warnings,
                    reuse_report,
                    profile: profile(release),
                },
            )
        }
        Command::Repl { deny_warnings } => cheby_repl::run_cached(
            &cheby_repl::ReplOptions { deny_warnings },
            colors,
            build_id::build_id(),
        ),
        Command::Test {
            filter,
            file_filter,
            module,
            deny_warnings,
            reuse_report,
            release,
            report_failures_only,
            seed,
            cases,
            no_failure_file,
            prune_failures,
            target,
            host,
            ..
        } => {
            // A file stands where the filter does, and the filter after it
            // (D-1949).
            let (file, filter) = match (filter, file_filter) {
                (Some(arg), filter) if single::names_file(&arg) => (Some(arg), filter),
                (filter, None) => (None, filter),
                (_, Some(_)) => {
                    return out.error(
                        "`cheby test` takes one filter; a first argument is a file only when it \
                         ends in `.cheby`",
                    );
                }
            };
            // `--seed random` is resolved here, so the driver sees a
            // number, and the note tells the user which one (D-1807).
            let (seed, noted) = match seed {
                None => (0, false),
                Some(Seed::Fixed(seed)) => (seed, false),
                Some(Seed::Random) => (random_seed(), true),
            };
            test(
                out,
                file.as_deref(),
                (target, host),
                cheby_driver::TestOptions {
                    filter,
                    module,
                    deny_warnings,
                    reuse_report,
                    profile: profile(release),
                    seed,
                    cases,
                    no_failure_file,
                    prune_failures,
                    js: None,
                },
                cheby_driver::ReportStyle {
                    json: cli.format == Format::Json,
                    failures_only: report_failures_only,
                },
                noted,
            )
        }
        Command::Fmt { check, paths } => fmt(out, check, &paths),
        // The flag only names the one transport there is.
        Command::Lsp { .. } => cheby_lsp::run(cheby_lsp::ServerOptions {
            build: build_id::build_id(),
            // Without its own path the server runs no child jobs.
            child: std::env::current_exe().ok(),
        }),
        Command::Doc {
            path: Some(path), ..
        } => doc(out, &path),
        Command::Doc {
            path: None,
            output,
            open,
        } => doc_pages(out, output, open),
        Command::Add {
            url,
            tag,
            rev,
            name,
        } => {
            let options = cheby_pkg::commands::AddOptions {
                url,
                tag,
                rev,
                name,
            };
            dependencies(out, &|root, store| {
                cheby_pkg::commands::add(root, store, &options)
            })
        }
        Command::Update => dependencies(out, &cheby_pkg::commands::update),
        Command::Fetch => dependencies(out, &cheby_pkg::commands::fetch),
        Command::Capabilities => capabilities(out),
        Command::Verify {
            modules,
            check,
            mutate,
            std,
        } => verify::verify(
            out,
            &verify::Args {
                modules,
                check,
                mutate,
                std,
            },
        ),
        Command::Explain { code } => explain(out, &code),
        Command::Completions { shell } => completions(out, shell),
        Command::Itself {
            command:
                SelfCommand::Update {
                    stable,
                    nightly,
                    version,
                },
        } => self_update(out, stable, nightly, version),
        Command::Backend(args) => cheby_lsp::child::main(args.into()),
    }
}

/// Writes to stderr. A failed write to stderr cannot be reported anywhere
/// else, so it is ignored.
fn write_stderr(text: &str) {
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// How the toolchain's own messages are written to stderr: colored or not,
/// and as text or, with `--format json`, as one JSON object per line
/// (D-1944).
#[derive(Clone, Copy)]
struct Out {
    colors: Colors,
    format: Format,
}

impl Out {
    /// Prints diagnostics in the layout of D-418, warnings as errors
    /// under `--deny-warnings` (D-549), or as JSON lines.
    fn diagnostics(self, out: &cheby_driver::CheckOutput) {
        match self.format {
            Format::Text => write_stderr(&out.render_with(self.colors)),
            Format::Json => write_stderr(&out.render_json()),
        }
        // The modules that import one with syntax errors were not checked
        // (D-1951): silence about them does not mean they are clean.
        if let Some(note) = out.unchecked_note() {
            self.note(&note);
        }
        // An internal error of that extra check comes after the syntax
        // errors, which are what the user fixes first (D-464, D-1951).
        if let Some(message) = &out.internal {
            let _ = self.error(message);
        }
    }

    /// Prints diagnostics that are not a check's, as `cheby fmt`'s syntax
    /// errors.
    fn errors(self, errors: &[cheby_diag::Diagnostic], sources: &cheby_diag::SourceMap) {
        match self.format {
            Format::Text => {
                write_stderr(&cheby_diag::render_all_with(errors, sources, self.colors));
            }
            Format::Json => {
                for error in errors {
                    write_stderr(&cheby_diag::render_json(error, sources, error.severity()));
                }
            }
        }
    }

    /// Prints an `error:` line without a code (D-442), or its JSON line,
    /// and returns status 1.
    fn error(self, message: &str) -> ExitCode {
        match self.format {
            Format::Text => write_stderr(&cheby_diag::render_tool_error(message, self.colors)),
            Format::Json => write_stderr(&cheby_diag::render_json_message("error", message)),
        }
        ExitCode::FAILURE
    }

    /// Prints a `help:` line that follows a tool error.
    fn help(self, message: &str) {
        match self.format {
            Format::Text => write_stderr(&cheby_diag::render_tool_help(message, self.colors)),
            Format::Json => write_stderr(&cheby_diag::render_json_message("help", message)),
        }
    }

    /// Prints a `note: …` line, given whole with its line break.
    fn note(self, line: &str) {
        match self.format {
            Format::Text => write_stderr(line),
            Format::Json => {
                let message = line.strip_prefix("note: ").unwrap_or(line).trim_end();
                write_stderr(&cheby_diag::render_json_message("note", message));
            }
        }
    }

    /// Prints a line for each fix that `cheby check --fix` applied:
    /// `fixed: src/main.cheby:7:11: <the help>` (D-1945).
    fn fixes(self, fixes: &[cheby_driver::AppliedFix]) {
        use cheby_diag::json_string;
        for fix in fixes {
            let line = match self.format {
                Format::Text => format!(
                    "fixed: {}:{}:{}: {}\n",
                    fix.path, fix.line, fix.column, fix.message
                ),
                Format::Json => cheby_diag::render_json_object(
                    "fix",
                    &[
                        ("code", json_string(&fix.code.to_string())),
                        ("message", json_string(&fix.message)),
                        ("file", json_string(&fix.path)),
                        ("line", fix.line.to_string()),
                        ("column", fix.column.to_string()),
                    ],
                ),
            };
            write_stderr(&line);
        }
    }
}

/// What `cheby <command>` works on: the single file `file` names
/// (D-1949), or the package that holds the current directory.
fn work(out: Out, file: Option<&str>, command: &str) -> Result<single::Work, ExitCode> {
    match file {
        Some(arg) => single::load(arg, command)
            .map(single::Work::File)
            .map_err(|message| out.error(&message)),
        None => package_root(out).map(single::Work::Package),
    }
}

/// The root of the package that holds the current directory.
fn package_root(out: Out) -> Result<std::path::PathBuf, ExitCode> {
    let cwd = std::env::current_dir()
        .map_err(|e| out.error(&format!("cannot read the current directory: {e}")))?;
    cheby_driver::find_package_root(&cwd).ok_or_else(|| {
        out.error("could not find `cheby.toml` in the current directory or any parent")
    })
}

/// The note of D-959, printed once on standard error before anything
/// else the command prints, when the cache cannot be used and the command
/// runs on a temporary one (D-1126).
fn fallback_note(fallback: &cheby_driver::cache::Fallback) -> String {
    format!(
        "note: the build cache cannot be used ({fallback}), so this command uses a temporary \
         cache that is deleted when it ends; set CHEBY_CACHE to a writable directory to keep \
         the cache between commands\n"
    )
}

/// What [`dependencies`] runs on the package's root and the store: a line for
/// each change.
type DependencyCommand<'a> =
    dyn Fn(&std::path::Path, &cheby_pkg::Store) -> Result<Vec<String>, cheby_pkg::PkgError> + 'a;

/// `cheby add`, `cheby update` and `cheby fetch` (§13.4): runs `command` on
/// the package and the store, and prints a line for each change.
fn dependencies(out: Out, command: &DependencyCommand<'_>) -> ExitCode {
    let root = match package_root(out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let store = match cheby_driver::dependencies::store() {
        Ok(store) => store,
        Err(e) => return out.error(e.message()),
    };
    match command(&root, &store) {
        Ok(lines) => {
            let mut text = lines.join("\n");
            if !text.is_empty() {
                text.push('\n');
            }
            match std::io::stdout().lock().write_all(text.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
        Err(e) => {
            let code = out.error(e.message());
            if let Some(help) = e.help() {
                out.help(help);
            }
            code
        }
    }
}

/// `cheby capabilities` (§13.4, D-2511, D-2804): a line for each package of
/// the build with the set its manifest declares, and for a git package, how
/// the root's grant covers it. Text is one line per package, and JSON one
/// `package` object per package (D-1944). It reads the manifests alone,
/// so it needs no network and no check, and a grant that does not cover a
/// set is listed, not an error: only a manifest that cannot be read, or a
/// package that is not downloaded, fails it.
fn capabilities(out: Out) -> ExitCode {
    let root = match package_root(out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let (check, listed) = match cheby_driver::grants::list(&root) {
        Ok(found) => found,
        Err(e) => return out.error(e.message()),
    };
    if !check.diagnostics.is_empty() {
        out.diagnostics(&check);
    }
    if check.has_errors() {
        return ExitCode::FAILURE;
    }
    let text: String = listed
        .iter()
        .map(|package| match out.format {
            Format::Text => format!("{}\n", listed_line(package)),
            Format::Json => listed_json(package),
        })
        .collect();
    match std::io::stdout().lock().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// The line of a listed package (D-2804): `app@0.1.0 (root): ["env"]`, or
/// for a git package, `example.org/net@1.1.0 (git): ["net-connect"], granted`.
fn listed_line(package: &cheby_driver::grants::Listed) -> String {
    use cheby_driver::grants::{Coverage, ListedSource};
    let set = package.capabilities;
    let shown = &package.shown;
    match &package.source {
        ListedSource::Root => format!("{shown} (root): {set}"),
        ListedSource::Path => format!("{shown} (path): {set}"),
        ListedSource::Git {
            overridden_by,
            grant,
            coverage,
            ..
        } => {
            let source = match overridden_by {
                Some(path) => format!("git, overridden by {path}"),
                None => "git".to_owned(),
            };
            let state = match (coverage, grant) {
                (Coverage::Covers, None) => "needs no grant".to_owned(),
                (Coverage::Covers, Some(_)) => "granted".to_owned(),
                (Coverage::Missing, _) => "no grant".to_owned(),
                (Coverage::Narrow(left_out), _) => format!("the grant leaves out {left_out}"),
                (Coverage::Wider(extra), _) => format!("the grant also has {extra}"),
            };
            format!("{shown} ({source}): {set}, {state}")
        }
    }
}

/// The JSON object of a listed package (D-1944, D-2804): `package`,
/// `source` (`root`, `path` or `git`) and `capabilities`, and for a git
/// package `url`, `overridden_by` when a directory stands in for it,
/// `granted` (`null` without a grant), `grant` (`covers`, `missing`,
/// `narrow` or `wider`) and the names a narrow grant leaves out
/// (`left_out`) or a wider one also has (`extra`).
fn listed_json(package: &cheby_driver::grants::Listed) -> String {
    use cheby_diag::json_string;
    use cheby_driver::grants::{Coverage, ListedSource};
    let names = |set: cheby_driver::grants::Set| {
        let names: Vec<String> = set.iter().map(|c| json_string(c.as_str())).collect();
        format!("[{}]", names.join(","))
    };
    let mut fields = vec![("package", json_string(&package.shown))];
    let source = match &package.source {
        ListedSource::Root => "root",
        ListedSource::Path => "path",
        ListedSource::Git { .. } => "git",
    };
    fields.push(("source", json_string(source)));
    fields.push(("capabilities", names(package.capabilities)));
    if let ListedSource::Git {
        url,
        overridden_by,
        grant,
        coverage,
    } = &package.source
    {
        fields.push(("url", json_string(url)));
        if let Some(path) = overridden_by {
            fields.push(("overridden_by", json_string(path)));
        }
        fields.push(("granted", grant.map_or_else(|| "null".to_owned(), names)));
        let (word, names_of) = match coverage {
            Coverage::Covers => ("covers", None),
            Coverage::Missing => ("missing", None),
            Coverage::Narrow(left_out) => ("narrow", Some(("left_out", *left_out))),
            Coverage::Wider(extra) => ("wider", Some(("extra", *extra))),
        };
        fields.push(("grant", json_string(word)));
        if let Some((key, set)) = names_of {
            fields.push((key, names(set)));
        }
    }
    cheby_diag::render_json_object("package", &fields)
}

/// Opens the build cache of `cheby check`, `cheby run` and `cheby test`
/// (D-959): `CHEBY_CACHE` or the OS default, with the build ID (D-957)
/// and the lookup log `CHEBY_CACHE_LOG` names (D-973). When it falls back
/// to a temporary cache, the note is printed first. A relative
/// `CHEBY_CACHE`, an unsafe root and a temporary cache that cannot be
/// created either are tool errors.
fn open_cache(out: Out) -> Result<cheby_driver::Cache, ExitCode> {
    use cheby_driver::cache::{CacheEnv, CacheLog};
    let log = CacheLog::from_var(std::env::var_os("CHEBY_CACHE_LOG"));
    match cheby_driver::Cache::open(&CacheEnv::from_process(), build_id::build_id(), log) {
        Ok((cache, fallback)) => {
            if let Some(fallback) = fallback {
                out.note(&fallback_note(&fallback));
            }
            Ok(cache)
        }
        Err(e) => Err(out.error(&e.to_string())),
    }
}

/// Ends the command's use of the cache (D-959, D-961, D-973): writes the
/// lookup log, trims when `trim`, and drops the store, which deletes a
/// temporary one, before the process exits. A log that cannot be written
/// is a tool error, and turns `code` into a failure.
fn finish_cache(out: Out, cache: cheby_driver::Cache, trim: bool, code: ExitCode) -> ExitCode {
    let _write = cheby_driver::phases::span(cheby_driver::phases::Phase::Write);
    match cache.finish(trim) {
        Ok(()) => code,
        Err(e) => out.error(&format!("cannot write CHEBY_CACHE_LOG: {e}")),
    }
}

/// `cheby check [--target T] [--deny-warnings]` (D-282, D-549, D-550):
/// checks the package that holds the current directory with every
/// implemented phase and prints its diagnostics. It reads and writes the
/// build cache's front records (D-955) and trims the cache at most once a
/// day at its end (D-961).
/// How many times `cheby check --fix` applies fixes and checks again
/// (D-1945).
const FIX_ROUNDS: u32 = 4;

fn check(out: Out, file: Option<&str>, options: cheby_driver::CheckOptions, fix: bool) -> ExitCode {
    let _phases = cheby_driver::phases::command("check");
    let work = match work(out, file, "check") {
        Ok(work) => work,
        Err(code) => return code,
    };
    if fix && work.is_stdin() {
        return out.error("`--fix` has no file to write to when the source is on standard input");
    }
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    // `--fix` (D-1945): the fixes of a check are applied and the package is
    // checked again, since a fix can clear the way for a later phase's
    // diagnostics (D-452); the last check's diagnostics are the output.
    let mut rounds: u32 = 0;
    let code = loop {
        let checked = match &work {
            single::Work::Package(root) => cheby_driver::check_cached(root, &options, &cache),
            single::Work::File(loaded) => {
                cheby_driver::check_file_cached(&loaded.file, &options, &cache)
            }
        };
        let result = match checked {
            Ok(result) => result,
            Err(e) => break out.error(e.message()),
        };
        if fix && rounds < FIX_ROUNDS {
            match cheby_driver::apply_fixes(work.origin(), &result) {
                Ok(applied) if applied.is_empty() => {}
                Ok(applied) => {
                    out.fixes(&applied);
                    rounds = rounds.saturating_add(1);
                    continue;
                }
                Err(e) => break out.error(e.message()),
            }
        }
        out.diagnostics(&result);
        break if result.has_errors() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    };
    finish_cache(out, cache, true, code)
}

/// `cheby run [module_path] [-- args]` (D-137, D-286): checks and compiles
/// the package with the JIT, then runs the module's `main`. Compile errors
/// are printed and exit with 1 before anything runs; warnings are printed
/// before the program starts, or, with `--deny-warnings`, stop it like
/// errors (D-549). The build reads and writes the cache's front records
/// (D-955); the cache is closed before the program starts, which may end
/// the process itself, and `cheby run` never trims (D-961). With
/// `--target js` it is [`run_js`].
fn run(
    out: Out,
    file: Option<&str>,
    (target, host): (Option<Target>, Option<Host>),
    options: cheby_driver::RunOptions,
) -> ExitCode {
    let _phases = cheby_driver::phases::command("run");
    let work = match work(out, file, "run") {
        Ok(work) => work,
        Err(code) => return code,
    };
    match target_of(&work, target) {
        Ok(cheby_driver::Target::Js) => return run_js(out, work, host, &options),
        Ok(cheby_driver::Target::Native) if host.is_some() => {
            return out.error("`--host` needs `--target js`");
        }
        Ok(cheby_driver::Target::Native) => {}
        Err(e) => return out.error(e.message()),
    }
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    let prepared = match &work {
        single::Work::Package(root) => cheby_driver::prepare_run_cached(root, options, &cache),
        single::Work::File(loaded) => {
            cheby_driver::prepare_run_file_cached(&loaded.file, options, &cache)
        }
    };
    let mut program = match prepared {
        Ok(cheby_driver::Prepared::Ready(program)) => program,
        Ok(cheby_driver::Prepared::CompileFailed(result)) => {
            out.diagnostics(&result);
            return finish_cache(out, cache, false, ExitCode::FAILURE);
        }
        Err(e) => {
            let code = out.error(e.message());
            return finish_cache(out, cache, false, code);
        }
    };
    out.diagnostics(program.output());
    // `--reuse-report` (D-717): after the warnings, before `main` runs.
    write_stderr(program.reuse_report());
    let finished = finish_cache(out, cache, false, ExitCode::SUCCESS);
    if finished != ExitCode::SUCCESS {
        return finished;
    }
    // D-797: the process exits right after `main`, so a
    // build without the leak check freezes the fibers left instead of
    // tearing them down (D-073, D-708); a debug build tears them down so
    // that the leak check sees what they held (D-710).
    program.set_at_exit(if cheby_runtime::LEAK_CHECK_ENABLED {
        AtExit::Teardown
    } else {
        AtExit::Freeze
    });
    match program.run() {
        Ok(status) => ExitCode::from(u8::try_from(status).unwrap_or(1)),
        Err(e) => out.error(e.message()),
    }
}

/// The tool error for `--reuse-report` on `js`.
const NO_REUSE_ON_JS: &str =
    "`--reuse-report` needs the `native` target: `js` reuses nothing in place";

/// The target a command works for (D-2261). A single file has no manifest
/// that could leave one out.
fn target_of(
    work: &single::Work,
    requested: Option<Target>,
) -> Result<cheby_driver::Target, cheby_driver::Error> {
    let requested = requested.map(Into::into);
    match work {
        single::Work::Package(root) => cheby_driver::build_target(root, requested),
        single::Work::File(_) => Ok(requested.unwrap_or(cheby_driver::Target::Native)),
    }
}

/// `cheby run --target js [--host node|bun]` (D-2260): builds the program
/// into the cache and starts the host, whose exit status is the command's.
fn run_js(
    out: Out,
    work: single::Work,
    host: Option<Host>,
    options: &cheby_driver::RunOptions,
) -> ExitCode {
    if options.reuse_report {
        return out.error(NO_REUSE_ON_JS);
    }
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    let host = host.map_or_default(Into::into);
    let program = match cheby_driver::prepare_run_js(work.origin(), options, host, &cache) {
        Ok(cheby_driver::PreparedJs::Ready(program)) => program,
        Ok(cheby_driver::PreparedJs::CompileFailed(result)) => {
            out.diagnostics(&result);
            return finish_cache(out, cache, false, ExitCode::FAILURE);
        }
        Err(e) => {
            let code = out.error(e.message());
            return finish_cache(out, cache, false, code);
        }
    };
    out.diagnostics(&program.output);
    // The source read from standard input is compiled, and its file would
    // outlive a process that another takes the place of.
    drop(work);
    let status = |ran: Result<i32, cheby_driver::Error>| match ran {
        Ok(status) => ExitCode::from(u8::try_from(status).unwrap_or(1)),
        Err(e) => out.error(e.message()),
    };
    // A temporary cache holds the program's files while it runs.
    if cache.store().is_temporary() {
        let code = status(program.run());
        return finish_cache(out, cache, false, code);
    }
    let finished = finish_cache(out, cache, false, ExitCode::SUCCESS);
    if finished != ExitCode::SUCCESS {
        return finished;
    }
    status(program.replace_process())
}

/// `cheby test [FILTER] [--module PATH]` (§13.6, D-541): checks and
/// compiles the package's selected tests, then runs them, several at once
/// (D-723), and prints each test's own output and a line per test in
/// source order, a block per failure and a summary to stdout. Compile
/// errors are printed and exit with 1 before any test runs; warnings are
/// printed first, or, with `--deny-warnings`, stop it like errors (D-549).
/// Exits with 0 when every selected test passes, 1 otherwise. The build
/// reads and writes the cache's front records (D-955); the cache is
/// trimmed at most once a day (D-961) and closed when the build ends,
/// before any test runs. With `seed_note`, for `--seed random`, the
/// note `note: seed N` follows the warnings and the reuse report (D-1980).
fn test(
    out: Out,
    file: Option<&str>,
    (target, host): (Option<Target>, Option<Host>),
    mut options: cheby_driver::TestOptions,
    report: cheby_driver::ReportStyle,
    seed_note: bool,
) -> ExitCode {
    let _phases = cheby_driver::phases::command("test");
    let work = match work(out, file, "test") {
        Ok(work) => work,
        Err(code) => return code,
    };
    // A file has no `cheby.toml` for a failure file to sit next to, so
    // there is nothing to prune (D-1976).
    if options.prune_failures && matches!(work, single::Work::File(_)) {
        return out.error("a single file has no `cheby.failures`");
    }
    match target_of(&work, target) {
        Ok(cheby_driver::Target::Js) if options.reuse_report => {
            return out.error(NO_REUSE_ON_JS);
        }
        Ok(cheby_driver::Target::Js) => {
            options.js = Some(host.map_or_default(Into::into));
        }
        Ok(cheby_driver::Target::Native) if host.is_some() => {
            return out.error("`--host` needs `--target js`");
        }
        Ok(cheby_driver::Target::Native) => {}
        Err(e) => return out.error(e.message()),
    }
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    let prepared = match &work {
        single::Work::Package(root) => cheby_driver::prepare_test_cached(root, &options, &cache),
        single::Work::File(loaded) => {
            cheby_driver::prepare_test_file_cached(&loaded.file, &options, &cache)
        }
    };
    let mut program = match prepared {
        Ok(cheby_driver::PreparedTests::Ready(program)) => program,
        Ok(cheby_driver::PreparedTests::CompileFailed(result)) => {
            out.diagnostics(&result);
            return finish_cache(out, cache, true, ExitCode::FAILURE);
        }
        Err(e) => {
            let code = out.error(e.message());
            return finish_cache(out, cache, true, code);
        }
    };
    out.diagnostics(program.output());
    // `--reuse-report` (D-717): after the warnings, before any test runs.
    write_stderr(program.reuse_report());
    let finished = finish_cache(out, cache, true, ExitCode::SUCCESS);
    if finished != ExitCode::SUCCESS {
        return finished;
    }
    // `--seed random` (D-1980): after the warnings and the reuse report,
    // before the first test, also when no test is selected. A compile error
    // returned above, so no note follows one.
    if seed_note {
        out.note(&format!("note: seed {}\n", options.seed));
    }
    // The tests' captured output is replayed through the process's own
    // stdout and stderr, as the tests would have written it, each test's
    // before its line (D-723, ADR-0062). A failed write of the report or of
    // that output ends the run with 1 and prints nothing more
    // (`terminated`, D-306, D-783); a tool error here is only a runtime
    // that cannot start or run a test.
    program.set_report(report);
    match program.run(&mut std::io::stdout(), &mut std::io::stderr()) {
        Ok(report) => {
            // D-1829, D-1975: the failure file's notes come after the
            // summary, and leave the exit status as it is.
            for note in &report.notes {
                out.note(note);
            }
            if report.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => out.error(e.message()),
    }
}

/// `cheby doc <path>` (§13.10, D-1947): looks `query` up in std and, inside
/// a package, in the package and its dependencies, and prints what it names
/// to standard output, as text or, with `--format json`, as JSON lines. A
/// package that cannot be read costs a note, and std still answers. A query
/// that names nothing is a tool error.
fn doc(out: Out, query: &str) -> ExitCode {
    let root = std::env::current_dir()
        .ok()
        .and_then(|cwd| cheby_driver::find_package_root(&cwd));
    let (index, unread) = match cheby_driver::analysis::api_index(root.as_deref()) {
        Ok(found) => found,
        Err(e) => return out.error(e.message()),
    };
    if let Some(why) = unread {
        out.note(&format!(
            "note: the package was not read, so only the standard library is searched: {why}\n"
        ));
    }
    let Some(found) = cheby_doc::lookup(&index, query) else {
        let code = out.error(&format!("nothing is named `{query}`"));
        out.help("`cheby doc std` lists the modules of the standard library");
        return code;
    };
    let text = match out.format {
        Format::Text => cheby_doc::render_text(&found),
        Format::Json => cheby_doc::render_json(&found),
    };
    if std::io::stdout().lock().write_all(text.as_bytes()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `cheby doc` without a path (§13.10, D-2440, D-2441): writes the HTML pages
/// of the package to `output`, else to `[doc] output` of its manifest, else
/// to `build/doc`, and prints the path of the first page. A package with an
/// error gets its diagnostics and no page.
fn doc_pages(out: Out, output: Option<std::path::PathBuf>, open: bool) -> ExitCode {
    let root = match package_root(out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    let checked = cheby_driver::check_cached(&root, &cheby_driver::CheckOptions::default(), &cache);
    let code = match checked {
        Ok(result) if result.has_errors() => {
            out.diagnostics(&result);
            ExitCode::FAILURE
        }
        Ok(_) => write_pages(out, &root, output, open),
        Err(e) => out.error(e.message()),
    };
    finish_cache(out, cache, true, code)
}

/// Writes the pages of the package at `root`, which checks.
fn write_pages(
    out: Out,
    root: &std::path::Path,
    output: Option<std::path::PathBuf>,
    open: bool,
) -> ExitCode {
    use cheby_doc::html::{INDEX, WriteError, site, write_site};
    let package = match cheby_driver::analysis::doc_package(root) {
        Ok(package) => package,
        Err(e) => return out.error(e.message()),
    };
    let dir = output.unwrap_or_else(|| {
        root.join(
            package
                .output
                .as_deref()
                .unwrap_or(cheby_doc::html::DEFAULT_OUTPUT),
        )
    });
    // Paths are shown as the user would write them in the working directory.
    let shown = |path: &std::path::Path| {
        let cwd = std::env::current_dir().unwrap_or_default();
        cheby_diag::display_path(path, &cwd)
    };
    match write_site(&dir, &site(&package)) {
        Ok(()) => {}
        Err(WriteError::NotOurs(path)) => {
            let code = out.error(&format!(
                "`{}` is in the way: `cheby doc` did not write it",
                shown(&path)
            ));
            out.help("move it, or give another directory with `-o` or with `output` in `[doc]`");
            return code;
        }
        Err(WriteError::Io(path, error)) => {
            return out.error(&format!("cannot write `{}`: {error}", shown(&path)));
        }
    }
    let index = dir.join(INDEX);
    let line = match out.format {
        Format::Text => format!("{}\n", shown(&index)),
        Format::Json => format!(
            "{{\"type\":\"doc\",\"path\":{}}}\n",
            cheby_diag::json_string(&shown(&index))
        ),
    };
    if std::io::stdout().lock().write_all(line.as_bytes()).is_err() {
        return ExitCode::FAILURE;
    }
    if open && let Err(e) = open_page(&index) {
        return out.error(&format!("cannot open `{}`: {e}", shown(&index)));
    }
    ExitCode::SUCCESS
}

/// Opens `page` with the program that the host opens pages with.
fn open_page(page: &std::path::Path) -> std::io::Result<()> {
    let page = std::path::absolute(page)?;
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("explorer");
        command.arg(page);
        command
    } else {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut command = std::process::Command::new(program);
        command.arg(page);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// `cheby new <name>` (D-1032, spec §13.1): creates the package `name` in
/// the working directory and prints nothing. An invalid name and an
/// existing path are tool errors that write nothing, the first with a
/// `help:` line when a valid name is close (D-464).
fn new(out: Out, name: &str, kind: cheby_driver::Kind, extras: new::Extras) -> ExitCode {
    match new::new_package(std::path::Path::new(""), name, kind, extras) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let code = out.error(&e.message());
            if let Some(help) = e.help() {
                out.help(&help);
            }
            code
        }
    }
}

/// Prints a text that `cheby` carries, never colored: `cheby guide` (D-1952)
/// the guide for coding agents, which `cheby new` writes as `AGENTS.md`, and
/// `cheby debugger-script` (D-3221) the formatters for a debugger.
fn print_text(text: &str) -> ExitCode {
    if std::io::stdout().lock().write_all(text.as_bytes()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `cheby self update` (D-2122): replaces this `cheby` with a release.
fn self_update(out: Out, stable: bool, nightly: bool, version: Option<String>) -> ExitCode {
    let channel = if nightly {
        Some(self_update::Channel::Nightly)
    } else if stable {
        Some(self_update::Channel::Stable)
    } else {
        None
    };
    let request = self_update::Request { channel, version };
    let releases = self_update::releases();
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return out.error(&format!("cannot find the running `cheby`: {e}")),
    };
    match self_update::update(&self_update::Current::running(), &request, &exe, &releases) {
        Ok(self_update::Outcome::UpToDate(line)) => {
            out.note(&format!("{line} is up to date\n"));
            ExitCode::SUCCESS
        }
        Ok(self_update::Outcome::Updated { from, to }) => {
            out.note(&format!("updated {from} to {to}\n"));
            ExitCode::SUCCESS
        }
        Err(message) => out.error(&message),
    }
}

/// `cheby completions <shell>` (D-1958): prints the script that turns
/// completion of `cheby` on in `shell`.
fn completions(out: Out, shell: complete::Shell) -> ExitCode {
    let script = match complete::registration(shell) {
        Ok(script) => script,
        Err(e) => return out.error(&format!("cannot write the script: {e}")),
    };
    if std::io::stdout().lock().write_all(&script).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `cheby explain <code>` (D-420): prints the code's explanation, the
/// text of `docs/diagnostics/<code>.md`, never colored.
fn explain(out: Out, code: &str) -> ExitCode {
    let text = cheby_diag::Code::parse(code).and_then(cheby_diag::codes::explanation);
    match text {
        Some(text) => {
            let mut stdout = std::io::stdout().lock();
            let written = stdout.write_all(text.as_bytes());
            let newline = if text.ends_with('\n') {
                Ok(())
            } else {
                stdout.write_all(b"\n")
            };
            if written.and(newline).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        None => out.error(&format!("no diagnostic has the code `{code}`")),
    }
}

/// One source `cheby fmt` formats.
struct FmtTarget {
    /// The file, or `None` for standard input (`-`).
    path: Option<std::path::PathBuf>,
    /// How `--check` and errors name it: as given on the command line, or
    /// relative to the package root (D-1146).
    display: String,
    /// The name of the package that holds it, which tells the imports of
    /// the package's own modules from other packages' (D-1953).
    package: Option<String>,
}

/// The name of the package around `path`, a file or, for standard input,
/// the working directory (D-1953): the name in the nearest `cheby.toml`
/// above it. `None` outside a package, or when the manifest cannot be
/// read. `known` keeps the answer for each package root.
fn package_around(
    path: Option<&std::path::Path>,
    known: &mut std::collections::BTreeMap<std::path::PathBuf, Option<String>>,
) -> Option<String> {
    let dir = match path {
        Some(path) => std::path::absolute(path).ok()?.parent()?.to_path_buf(),
        None => std::env::current_dir().ok()?,
    };
    let root = cheby_driver::find_package_root(&dir)?;
    known
        .entry(root)
        .or_insert_with_key(|root| cheby_driver::package_name(root))
        .clone()
}

/// `cheby fmt [--check] [PATH…]` (§13.7, D-1031): formats every `.cheby`
/// file under the package's `src/`, or the given files, at the formatter's
/// width; `-` reads standard input and writes standard output. A file with
/// a syntax error is reported with its diagnostics and left alone. A file
/// is rewritten only when it changes, through a temporary file renamed in
/// the same directory. With `--check`, nothing is written: the files that
/// would change are listed on standard output, one per line. Exits with 1
/// after any error, or with `--check` when a file would change.
fn fmt(out: Out, check: bool, paths: &[std::path::PathBuf]) -> ExitCode {
    let targets: Vec<FmtTarget> = if paths.is_empty() {
        let root = match package_root(out) {
            Ok(root) => root,
            Err(code) => return code,
        };
        let src = root.join("src");
        let package = cheby_driver::package_name(&root);
        match package_sources(&src) {
            Ok(files) => files
                .into_iter()
                .map(|path| FmtTarget {
                    display: cheby_diag::display_path(&path, &root),
                    path: Some(path),
                    package: package.clone(),
                })
                .collect(),
            Err(e) => return out.error(&format!("cannot read `{}`: {e}", src.display())),
        }
    } else {
        let mut known = std::collections::BTreeMap::new();
        paths
            .iter()
            .map(|path| {
                let file = (path.as_os_str() != "-").then(|| path.clone());
                FmtTarget {
                    display: path.display().to_string(),
                    package: package_around(file.as_deref(), &mut known),
                    path: file,
                }
            })
            .collect()
    };
    let mut failed = false;
    let mut would_change = false;
    for target in &targets {
        match fmt_one(out, target, check) {
            Ok(changed) if check && changed => {
                would_change = true;
                let mut stdout = std::io::stdout().lock();
                if writeln!(stdout, "{}", target.display).is_err() {
                    failed = true;
                }
            }
            Ok(_) => {}
            Err(()) => failed = true,
        }
    }
    if failed || would_change {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Formats one source. `Ok(true)` when formatting changes it; the change
/// is written unless `check` is set. Errors are reported here.
fn fmt_one(out: Out, target: &FmtTarget, check: bool) -> Result<bool, ()> {
    let fail = |message: String| {
        let _ = out.error(&message);
    };
    let text = if let Some(path) = &target.path {
        std::fs::read_to_string(path)
            .map_err(|e| fail(format!("cannot read `{}`: {e}", target.display)))?
    } else {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut text)
            .map_err(|e| fail(format!("cannot read standard input: {e}")))?;
        text
    };
    let name = if target.path.is_some() {
        target.display.as_str()
    } else {
        "<stdin>"
    };
    let mut sources = cheby_diag::SourceMap::new();
    let file = sources
        .add_file(name, text.as_str())
        .map_err(|e| fail(e.to_string()))?;
    let formatted =
        match cheby_fmt::format_file(file, &text, cheby_fmt::WIDTH, target.package.as_deref()) {
            Ok(formatted) => formatted,
            Err(e) => {
                out.errors(e.errors(), &sources);
                return Err(());
            }
        };
    let changed = formatted != text;
    if check {
        return Ok(changed);
    }
    match &target.path {
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(formatted.as_bytes())
                .and_then(|()| stdout.flush())
                .map_err(|e| fail(format!("cannot write standard output: {e}")))?;
        }
        Some(path) if changed => replace_file(path, &formatted)
            .map_err(|e| fail(format!("cannot write `{}`: {e}", target.display)))?,
        Some(_) => {}
    }
    Ok(changed)
}

/// Replaces `path`'s contents with `text` through a temporary file in the
/// same directory, renamed over it, so a reader never sees half a file.
/// The temporary file takes the original's permissions. A symbolic link
/// is followed: its target is rewritten and the link stays a link. A
/// read-only file is an error and is left alone (D-1154).
fn replace_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let path = cheby_pkg::canonicalize(path)?;
    if std::fs::metadata(&path)?.permissions().readonly() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    let path = path.as_path();
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the path names no file"))?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the path names no file"))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".fmt-{}.tmp", std::process::id()));
    let temp = dir.join(temp_name);
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        let permissions = std::fs::metadata(path)?.permissions();
        std::fs::set_permissions(&temp, permissions)?;
        std::fs::rename(&temp, path)
    };
    let result = write();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Every `.cheby` file under `src`, sorted by path. Hidden entries are
/// skipped, as module discovery skips them (D-208). Symbolic links are
/// followed, but each directory and each file is visited once, under the
/// first path that reaches it in sorted order, so a link cycle ends the
/// walk instead of listing one file under many paths
/// (D-1151).
fn package_sources(src: &std::path::Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    let mut seen_dirs = std::collections::BTreeSet::new();
    let mut seen_files = std::collections::BTreeSet::new();
    let mut dirs = vec![src.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        if !seen_dirs.insert(cheby_pkg::canonicalize(&dir)?) {
            continue;
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with('.') {
                entries.push(entry.path());
            }
        }
        entries.sort();
        let mut inner = Vec::new();
        for path in entries {
            // A dangling or looping link is neither a file nor a
            // directory, and is skipped.
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                inner.push(path);
            } else if meta.is_file()
                && path.extension().is_some_and(|e| e == "cheby")
                && seen_files.insert(cheby_pkg::canonicalize(&path)?)
            {
                files.push(path);
            }
        }
        // Depth first, in sorted order.
        dirs.extend(inner.into_iter().rev());
    }
    files.sort();
    Ok(files)
}

/// The profile of `--release`: release with the flag, debug without.
const fn profile(release: bool) -> cheby_driver::Profile {
    if release {
        cheby_driver::Profile::Release
    } else {
        cheby_driver::Profile::Debug
    }
}

/// The kind of `cheby new`'s package: a library with `--library` (D-1872).
const fn kind(library: bool) -> cheby_driver::Kind {
    if library {
        cheby_driver::Kind::Library
    } else {
        cheby_driver::Kind::Program
    }
}

/// What `cheby build` was asked for.
struct BuildArgs {
    module_path: Option<String>,
    target: Option<Target>,
    platform: Option<cheby_driver::Platform>,
    output: Option<std::path::PathBuf>,
    js: cheby_driver::JsOutput,
    deny_warnings: bool,
    profile: cheby_driver::Profile,
    /// `--debug-info`, for `native` only (D-2644).
    debug_info: bool,
}

/// `cheby build [module_path] [--target native|js] [--platform PLATFORM]
/// [-o PATH] [--deny-warnings]` (D-937): builds the module's `main`, the root
/// module's by default, into an executable for the host, or for the platform
/// that `--platform` names, which implies `native` (D-2475, D-2569), written
/// to `build/native/<package>` (or `<module path with :: replaced by ->`)
/// under the package root, or to `-o PATH`, a relative path being taken
/// from the current directory. The default target is `native` when the
/// manifest allows it; a target the manifest leaves out is `cheby check`'s
/// tool error (D-550); `--target js` writes a directory of ES modules
/// (D-2255) or one module with `--bundle` (D-2256).
/// Warnings go to standard error before the link, and `--deny-warnings`
/// stops the build after them (D-549); success prints nothing else. The
/// build reads and writes the cache's front records (D-955) and trims the
/// cache at most once a day at its end (D-961). It needs the runtime
/// archive next to `cheby` (`cargo build -p cheby_rt_exe`, D-929).
fn build(out: Out, args: BuildArgs) -> ExitCode {
    let _phases = cheby_driver::phases::command("build");
    let root = match package_root(out) {
        Ok(root) => root,
        Err(code) => return code,
    };
    if args.platform.is_some() && matches!(args.target, Some(Target::Js)) {
        return out.error("`--platform` needs `--target native`");
    }
    // A platform means an executable (D-2569).
    let requested = match args.platform {
        Some(_) => Some(cheby_driver::Target::Native),
        None => args.target.map(Into::into),
    };
    let target = match cheby_driver::build_target(&root, requested) {
        Ok(target) => target,
        Err(e) => return out.error(e.message()),
    };
    let is_js = matches!(target, cheby_driver::Target::Js);
    let js_flags = [
        ("--bundle", args.js.bundle),
        ("--minify", args.js.minify),
        ("--source-maps", args.js.source_maps),
    ];
    if let Some((flag, _)) = js_flags.iter().find(|(_, given)| *given && !is_js) {
        return out.error(&format!("`{flag}` needs `--target js`"));
    }
    // D-2644: full debug info is DWARF, which only native code has.
    if args.debug_info && is_js {
        return out.error("`--debug-info` needs `--target native`");
    }
    let output = match args.output {
        Some(path) if path.is_relative() => match std::env::current_dir() {
            Ok(cwd) => Some(cwd.join(path)),
            Err(e) => return out.error(&format!("cannot read the current directory: {e}")),
        },
        other => other,
    };
    let cache = match open_cache(out) {
        Ok(cache) => cache,
        Err(code) => return code,
    };
    let options = cheby_driver::BuildOptions {
        module_path: args.module_path,
        output,
        platform: args.platform,
        deny_warnings: args.deny_warnings,
        profile: args.profile,
        debug_info: args.debug_info,
    };
    // The warnings are printed once the build has passed every check, before
    // the link, which may still fail.
    let warn = &mut |warnings: &cheby_driver::CheckOutput| out.diagnostics(warnings);
    let built = if is_js {
        cheby_driver::build_js(&root, &options, args.js, &cache, warn)
    } else {
        cheby_driver::build_cached_with(&root, &options, &cache, warn)
    };
    let code = match built {
        Ok(cheby_driver::BuildOutcome::Linked { .. } | cheby_driver::BuildOutcome::Compiled(_)) => {
            ExitCode::SUCCESS
        }
        Ok(cheby_driver::BuildOutcome::CompileFailed(result)) => {
            out.diagnostics(&result);
            ExitCode::FAILURE
        }
        Err(e) => out.error(e.message()),
    };
    finish_cache(out, cache, true, code)
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser as _};

    use super::{Cli, Command, Host, MAX_SAFE, Seed, Target};

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    /// Every command of spec §13.1 is present.
    #[test]
    fn lists_all_spec_commands() {
        let cmd = Cli::command();
        let names: Vec<_> = cmd.get_subcommands().map(clap::Command::get_name).collect();
        for expected in [
            "new", "check", "build", "run", "repl", "test", "fmt", "lsp", "doc", "add", "update",
            "fetch", "explain",
        ] {
            assert!(names.contains(&expected), "missing command `{expected}`");
        }
    }

    /// The language server's child command parses as the server starts it
    /// (plan §1.8, D-1410), and joins the global `-j`.
    #[test]
    fn parses_the_hidden_backend_command() {
        let cli = Cli::try_parse_from([
            "cheby",
            "-j",
            "2",
            "__backend",
            "--schema",
            "1",
            "--root",
            "/pkg",
            "--want",
            "constants",
        ])
        .unwrap();
        assert_eq!(cli.jobs.map(std::num::NonZeroUsize::get), Some(2));
        let Command::Backend(args) = cli.command else {
            panic!("not `__backend`: {:?}", cli.command);
        };
        let args = cheby_lsp::child::Args::from(args);
        assert_eq!(args.schema, 1);
        assert_eq!(args.root, std::path::Path::new("/pkg"));
        assert_eq!(args.target, None);
        assert_eq!(args.want, "constants");
        assert_eq!(args.max_text, cheby_lsp::child::MAX_TEXT);
        assert_eq!(args.mir, None);
        let cli = Cli::try_parse_from([
            "cheby",
            "__backend",
            "--schema",
            "1",
            "--root",
            "/pkg",
            "--want",
            "ownership",
            "--mir",
            "app::shapes",
            "area",
            "--max-text",
            "10",
        ])
        .unwrap();
        let Command::Backend(args) = cli.command else {
            panic!("not `__backend`: {:?}", cli.command);
        };
        let args = cheby_lsp::child::Args::from(args);
        assert_eq!(args.max_text, 10);
        assert_eq!(
            args.mir,
            Some(("app::shapes".to_owned(), "area".to_owned()))
        );
        assert!(
            Cli::try_parse_from(["cheby", "__backend", "--root", "/pkg", "--want", "x"]).is_err(),
            "`--schema` is required"
        );
    }

    /// `cheby completions <shell>` takes one of the five shells (D-1958).
    // @decisions: D-1958
    #[test]
    fn parses_the_completions_shell() {
        for (name, shell) in [
            ("bash", super::complete::Shell::Bash),
            ("elvish", super::complete::Shell::Elvish),
            ("fish", super::complete::Shell::Fish),
            ("powershell", super::complete::Shell::Powershell),
            ("zsh", super::complete::Shell::Zsh),
        ] {
            let cli = Cli::try_parse_from(["cheby", "completions", name]).unwrap();
            assert!(
                matches!(cli.command, Command::Completions { shell: parsed } if parsed == shell),
                "{name}"
            );
        }
        assert!(Cli::try_parse_from(["cheby", "completions"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "completions", "tcsh"]).is_err());
    }

    /// `__backend` is hidden: `--help` does not list it (D-1410).
    #[test]
    fn help_hides_the_backend_command() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("lsp"), "{help}");
        assert!(!help.contains("__backend"), "{help}");
        assert!(!help.contains("backend"), "{help}");
    }

    /// `--deny-warnings` on `check`, `run`, `test` and `repl` (D-549),
    /// `check --target` (D-550) and the global `-j`/`--jobs` (D-551).
    #[test]
    fn parses_the_build_flags() {
        let cli =
            Cli::try_parse_from(["cheby", "check", "--target", "js", "--deny-warnings"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Check {
                file: None,
                target: Some(Target::Js),
                deny_warnings: true,
                fix: false,
                watch: false,
            }
        ));
        assert_eq!(cli.jobs, None);
        let cli = Cli::try_parse_from([
            "cheby",
            "-j",
            "3",
            "run",
            "--deny-warnings",
            "--",
            "-j",
            "x",
        ])
        .unwrap();
        assert_eq!(cli.jobs.map(std::num::NonZeroUsize::get), Some(3));
        let Command::Run {
            deny_warnings,
            args,
            ..
        } = cli.command
        else {
            panic!("not run");
        };
        assert!(deny_warnings);
        assert_eq!(args, ["-j", "x"]);
        let cli = Cli::try_parse_from(["cheby", "test", "--jobs", "1", "--deny-warnings", "adds"])
            .unwrap();
        assert_eq!(cli.jobs.map(std::num::NonZeroUsize::get), Some(1));
        assert!(matches!(
            cli.command,
            Command::Test {
                deny_warnings: true,
                ..
            }
        ));
        let cli = Cli::try_parse_from(["cheby", "repl", "--deny-warnings"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Repl {
                deny_warnings: true
            }
        ));
        assert!(Cli::try_parse_from(["cheby", "-j", "0", "check"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "check", "--target", "wasm"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "fmt", "--deny-warnings"]).is_err());
    }

    /// `--reuse-report` on `run` and `test` only (D-717), and before `--`
    /// only: after it, it is the program's argument.
    #[test]
    fn parses_the_reuse_report_flag() {
        let cli = Cli::try_parse_from(["cheby", "run", "--reuse-report"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Run {
                reuse_report: true,
                ..
            }
        ));
        let cli = Cli::try_parse_from(["cheby", "run", "--", "--reuse-report"]).unwrap();
        let Command::Run {
            reuse_report, args, ..
        } = cli.command
        else {
            panic!("not run");
        };
        assert!(!reuse_report);
        assert_eq!(args, ["--reuse-report"]);
        let cli = Cli::try_parse_from(["cheby", "test", "--reuse-report", "adds"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Test {
                reuse_report: true,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["cheby", "check", "--reuse-report"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "repl", "--reuse-report"]).is_err());
    }

    /// `cheby build [module_path] [--target T] [-o PATH] [--deny-warnings]`
    /// (D-937), with the global `-j`.
    #[test]
    fn parses_the_build_arguments() {
        let cli = Cli::try_parse_from(["cheby", "build"]).unwrap();
        let Command::Build {
            module_path,
            target,
            platform,
            output,
            bundle,
            minify,
            source_maps,
            deny_warnings,
            release,
            debug_info,
        } = cli.command
        else {
            panic!("not build");
        };
        assert_eq!(module_path, None);
        assert!(target.is_none() && output.is_none() && !deny_warnings && !release);
        assert!(!bundle && !minify && !source_maps && !debug_info && platform.is_none());
        let cli = Cli::try_parse_from([
            "cheby",
            "-j",
            "2",
            "build",
            "app::tools",
            "--target",
            "native",
            "-o",
            "out/app",
            "--deny-warnings",
            "--debug-info",
        ])
        .unwrap();
        assert_eq!(cli.jobs.map(std::num::NonZeroUsize::get), Some(2));
        let Command::Build {
            module_path,
            target,
            output,
            deny_warnings,
            debug_info,
            ..
        } = cli.command
        else {
            panic!("not build");
        };
        assert_eq!(module_path.as_deref(), Some("app::tools"));
        assert!(matches!(target, Some(Target::Native)));
        assert_eq!(output, Some(std::path::PathBuf::from("out/app")));
        assert!(deny_warnings && debug_info);
        // D-2475: `--platform` takes the five names, and is a flag of `build`
        // only.
        for platform in cheby_driver::Platform::ALL {
            let cli =
                Cli::try_parse_from(["cheby", "build", "--platform", platform.name()]).unwrap();
            let Command::Build { platform: got, .. } = cli.command else {
                panic!("not build");
            };
            assert_eq!(got.map(cheby_driver::Platform::from), Some(platform));
        }
        assert!(Cli::try_parse_from(["cheby", "build", "--platform", "macos-x86_64"]).is_err());
        for command in ["run", "test", "check"] {
            let args = ["cheby", command, "--platform", "linux-x86_64"];
            assert!(Cli::try_parse_from(args).is_err(), "{command}");
        }
        // D-2644: `--debug-info` is a flag of `build` only.
        assert!(Cli::try_parse_from(["cheby", "run", "--debug-info"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "build", "--target", "wasm"]).is_err());
    }

    /// The flags of a JS build (D-2256, D-2257, D-2259) on `build` only, and
    /// `--target` and `--host` on `run` (D-2260).
    #[test]
    fn parses_the_js_flags() {
        let flags = ["cheby", "build", "--target", "js", "--bundle", "--minify"];
        let Command::Build {
            target,
            bundle,
            minify,
            source_maps,
            ..
        } = Cli::try_parse_from(flags).unwrap().command
        else {
            panic!("not build");
        };
        assert!(matches!(target, Some(Target::Js)));
        assert!(bundle && minify && !source_maps);
        let run = ["cheby", "run", "--target", "js", "--host", "bun", "app::a"];
        let Command::Run {
            module_path,
            target,
            host,
            ..
        } = Cli::try_parse_from(run).unwrap().command
        else {
            panic!("not run");
        };
        assert_eq!(module_path.as_deref(), Some("app::a"));
        assert!(matches!(target, Some(Target::Js)));
        assert!(matches!(host, Some(Host::Bun)));
        assert!(Cli::try_parse_from(["cheby", "run", "--host", "deno"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "run", "--bundle"]).is_err());
    }

    /// `--release` on `build`, `run` and `test` only, before `--` only, and
    /// the debug profile without it: `check`, the REPL, the language server
    /// and `fmt` have no profile.
    #[test]
    fn parses_the_release_flag() {
        let cli = Cli::try_parse_from(["cheby", "build", "--release"]).unwrap();
        assert!(matches!(cli.command, Command::Build { release: true, .. }));
        let cli = Cli::try_parse_from(["cheby", "run", "--release", "--", "--release"]).unwrap();
        let Command::Run { release, args, .. } = cli.command else {
            panic!("not run");
        };
        assert!(release);
        assert_eq!(args, ["--release"]);
        let cli = Cli::try_parse_from(["cheby", "run", "--", "--release"]).unwrap();
        assert!(matches!(cli.command, Command::Run { release: false, .. }));
        let cli = Cli::try_parse_from(["cheby", "test", "--release", "adds"]).unwrap();
        assert!(matches!(cli.command, Command::Test { release: true, .. }));
        let cli = Cli::try_parse_from(["cheby", "test"]).unwrap();
        assert!(matches!(cli.command, Command::Test { release: false, .. }));
        for command in ["check", "repl", "lsp", "fmt", "new"] {
            assert!(
                Cli::try_parse_from(["cheby", command, "--release"]).is_err(),
                "{command} takes no --release"
            );
        }
        assert_eq!(super::profile(true), cheby_driver::Profile::Release);
        assert_eq!(super::profile(false), cheby_driver::Profile::Debug);
    }

    /// The flags of property tests on `cheby test` (D-1831): `--seed` takes
    /// `random` or 0 to 2⁵³−1 and `--cases` 1 to 2⁵³−1 (D-1980), and
    /// `--prune-failures` with `--no-failure-file` is a usage error
    /// (D-1976). None is global (D-937).
    #[test]
    fn parses_the_property_flags() {
        let test = |args: &[&str]| -> Result<Command, clap::error::ErrorKind> {
            Cli::try_parse_from(["cheby", "test"].iter().chain(args).copied())
                .map(|cli| cli.command)
                .map_err(|e| e.kind())
        };
        let Ok(Command::Test {
            seed,
            cases,
            no_failure_file,
            prune_failures,
            ..
        }) = test(&[])
        else {
            panic!("not test");
        };
        assert_eq!((seed, cases), (None, None));
        assert!(!no_failure_file && !prune_failures);
        for (word, expected) in [
            ("random", Seed::Random),
            ("0", Seed::Fixed(0)),
            ("42", Seed::Fixed(42)),
            ("9007199254740991", Seed::Fixed(MAX_SAFE)),
            // A sign or leading zeros are accepted, as `i64` reads them
            // (D-2011).
            ("+7", Seed::Fixed(7)),
            ("007", Seed::Fixed(7)),
            ("-0", Seed::Fixed(0)),
        ] {
            assert!(
                matches!(test(&["--seed", word]), Ok(Command::Test { seed: Some(seed), .. }) if seed == expected),
                "--seed {word}"
            );
        }
        for word in ["9007199254740992", "-1", "Random", "", "1.5", "x"] {
            assert_eq!(
                test(&[&format!("--seed={word}")]).err(),
                Some(clap::error::ErrorKind::ValueValidation),
                "--seed {word}"
            );
        }
        for (word, expected) in [
            ("1", 1),
            ("250", 250),
            ("9007199254740991", MAX_SAFE),
            ("+7", 7),
            ("007", 7),
        ] {
            assert!(
                matches!(test(&["--cases", word]), Ok(Command::Test { cases: Some(cases), .. }) if cases == expected),
                "--cases {word}"
            );
        }
        for word in ["0", "-0", "-3", "9007199254740992", "many"] {
            assert_eq!(
                test(&[&format!("--cases={word}")]).err(),
                Some(clap::error::ErrorKind::ValueValidation),
                "--cases {word}"
            );
        }
        // The range's message shows the value as written (D-2002, D-2011).
        assert_eq!(
            super::parse_cases("-0"),
            Err(format!("-0 is not in 1..={MAX_SAFE}"))
        );
        assert!(matches!(
            test(&["--no-failure-file", "adds"]),
            Ok(Command::Test {
                no_failure_file: true,
                prune_failures: false,
                ..
            })
        ));
        assert!(matches!(
            test(&["--prune-failures"]),
            Ok(Command::Test {
                no_failure_file: false,
                prune_failures: true,
                ..
            })
        ));
        assert_eq!(
            test(&["--prune-failures", "--no-failure-file"]).err(),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        for flag in [
            "--seed=1",
            "--cases=1",
            "--no-failure-file",
            "--prune-failures",
        ] {
            assert!(
                Cli::try_parse_from(["cheby", "run", flag]).is_err(),
                "{flag} is not global"
            );
        }
        assert!((0..=MAX_SAFE).contains(&super::random_seed()));
    }

    /// Every refused value of the property flags is a usage error with
    /// status 2 (D-1980). A negative number after a space is the flag's
    /// value, refused with the flag's range, as after `=`, and a bad seed's
    /// message says what `--seed` accepts (D-2002).
    #[test]
    fn refused_property_flags_are_usage_errors() {
        let seed_message = "expected `random` or a whole number from 0 to 9007199254740991";
        for (args, ends) in [
            (&["--cases", "0"][..], "0 is not in 1..=9007199254740991"),
            (&["--cases", "-3"], "-3 is not in 1..=9007199254740991"),
            (&["--cases=-3"], "-3 is not in 1..=9007199254740991"),
            (
                &["--cases", "99999999999999999999"],
                "99999999999999999999 is not in 1..=9007199254740991",
            ),
            (
                &["--cases", "-99999999999999999999"],
                "-99999999999999999999 is not in 1..=9007199254740991",
            ),
            (&["--cases", "many"], "many is not in 1..=9007199254740991"),
            (&["--cases", "-1.5"], "-1.5 is not in 1..=9007199254740991"),
            (&["--seed", "99999999999999999999"], seed_message),
            (&["--seed", "-1"], seed_message),
            (&["--seed", "-3"], seed_message),
            (&["--seed", "rand"], seed_message),
            (&["--seed", "9007199254740992"], seed_message),
            (&["--seed="], seed_message),
        ] {
            let usage = Cli::try_parse_from(["cheby", "test"].iter().chain(args).copied())
                .expect_err("a usage error");
            assert_eq!(
                usage.kind(),
                clap::error::ErrorKind::ValueValidation,
                "{args:?}"
            );
            assert_eq!(usage.exit_code(), 2, "{args:?}");
            let message = usage.to_string();
            let first = message.lines().next().unwrap_or_default();
            assert!(first.ends_with(ends), "{args:?}: {message}");
        }
        let conflict =
            Cli::try_parse_from(["cheby", "test", "--prune-failures", "--no-failure-file"])
                .expect_err("a usage error");
        assert_eq!(conflict.exit_code(), 2);
    }

    /// `cheby new <name>` takes exactly one name (D-1032).
    #[test]
    fn cheby_new_parses_one_name() {
        let cli = Cli::try_parse_from(["cheby", "new", "my_app"]).unwrap();
        assert!(
            matches!(cli.command, Command::New { name, library: false, no_guide: false, no_docs: false } if name == "my_app")
        );
        assert!(Cli::try_parse_from(["cheby", "new"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "new", "a", "b"]).is_err());
    }

    /// `cheby fmt [--check] [PATH…]` with `-` for standard input
    /// (D-1031), the global flags, and no `--deny-warnings`.
    // @decisions: D-079, D-1031
    #[test]
    fn parses_the_fmt_arguments() {
        let cli = Cli::try_parse_from(["cheby", "fmt"]).unwrap();
        let Command::Fmt { check, paths } = cli.command else {
            panic!("not fmt");
        };
        assert!(!check);
        assert_eq!(paths, Vec::<std::path::PathBuf>::new());
        let cli = Cli::try_parse_from([
            "cheby",
            "--color",
            "never",
            "-j",
            "2",
            "fmt",
            "--check",
            "src/a.cheby",
            "-",
            "b.cheby",
        ])
        .unwrap();
        assert_eq!(cli.jobs.map(std::num::NonZeroUsize::get), Some(2));
        let Command::Fmt { check, paths } = cli.command else {
            panic!("not fmt");
        };
        assert!(check);
        assert_eq!(
            paths,
            ["src/a.cheby", "-", "b.cheby"].map(std::path::PathBuf::from)
        );
        let cli = Cli::try_parse_from(["cheby", "fmt", "-", "--color=always"]).unwrap();
        assert!(matches!(cli.command, Command::Fmt { check: false, .. }));
        assert!(Cli::try_parse_from(["cheby", "fmt", "--deny-warnings", "-"]).is_err());
        assert!(Cli::try_parse_from(["cheby", "fmt", "--width", "80"]).is_err());
        // No option changes the style (D-079).
        let command = Cli::command();
        let fmt = command.find_subcommand("fmt").unwrap();
        let ids: Vec<&str> = fmt.get_arguments().map(|a| a.get_id().as_str()).collect();
        assert_eq!(ids, ["check", "paths"]);
    }
}
