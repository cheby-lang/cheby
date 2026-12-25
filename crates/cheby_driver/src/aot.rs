//! `cheby build` (D-924, D-937): the package's `main` into an executable,
//! through the build cache's front records and in-memory code records.
//!
//! The front end runs as `cheby run` runs it (D-955), warm with a cache:
//! it checks only what the build needs (D-1250, N9) over the Build
//! family's own package index (D-962), and starts again with every module
//! checked when the build wants a hit's body (D-1256). `main` is chosen by
//! `cheby run`'s rules (D-137, D-464), and the modules `main` needs are
//! lowered whole as `cheby run` lowers them (D-966), through `cheby run`'s
//! code records (D-914, D-924): a package unit whose `run` record hits is
//! not lowered, std's units come from std's code records (D-1264), and each
//! fresh code unit is compiled alone into the record `cheby run` would
//! compile and store (D-917, D-1220), and stored. Every record is replayed
//! into one object under its module path, in build order (D-915), and the
//! entries unit, compiled alone too and never stored (D-964), goes into
//! the program object with `cb$image` and the C `main` (D-1111). `lld`
//! links them with the runtime archive (D-929, D-933, D-2474), and
//! drops the functions nothing reaches with their record entries
//! (D-1253, `cheby_link`).
//!
//! Before anything links, in this order:
//!
//! - the package's `[native]` C sources are compiled (cached) and its
//!   shared library loaded by the front end, as for `cheby run` (D-940 to
//!   D-942); the same C objects and the `libraries` go into the link
//!   after the program object (D-1198);
//! - E0053 for every native symbol that a reached `@external` names and
//!   D-943's build resolver cannot find: the runtime's exported names,
//!   then the package's shared library, then each system library of the
//!   archive opened by its recorded file name
//!   ([`cheby_link::native_libs`]), then the C functions the runtime
//!   supplies (D-3158); a symbol that it cannot find and
//!   that only unreached functions of whole modules name gets a hidden
//!   stub in the program object, which calls `cheby_rt_unresolved`
//!   (D-943, [`ProgramSpec::stubs`]);
//! - the constants `main` reaches come from their cache entries where they
//!   hit (D-977, D-1261), and the rest are evaluated as under `cheby run`,
//!   in a module of their own on `plain` code (D-978), whose errors stop
//!   the build; their images go into the program object's constants table
//!   ([`ProgramSpec::constants`]), which the executable's start installs
//!   before `main` (D-979, D-924);
//! - the runtime archive is found and its runtime ID checked (D-929,
//!   D-930).
//!
//! With `--release` ([`BuildOptions::profile`]) the units are compiled in
//! the release profile, through `cheby run --release`'s release records
//! (D-2590) and with std's release records; every record and the entries
//! unit are release code, which [`cheby_link::link::check_profiles`]
//! checks before anything links, and the executable goes to the same path.
//!
//! A link for Windows also takes Microsoft's libraries
//! ([`crate::windows_libs`]), which the first build fetches once its program
//! has compiled (D-3163).
//!
//! With `--platform` ([`BuildOptions::platform`], D-2475) for another platform
//! than the host's, the units are compiled for that platform's fixed
//! instruction set under keys of its own ([`cheby_mir::MirOptions::platform`]),
//! while constants are evaluated here, on the host's code. The archive is the
//! platform's ([`crate::packs`], D-2476, D-3184), and so are the C library's names that
//! E0053 looks up ([`SystemNames`], D-3185) and the line of the link. A build
//! with native code is refused by the front end (D-2477).
//!
//! User layouts and `@std_hooks` reach executables through the module
//! records (D-919): each record lists its unit's types, constructors,
//! layout words, constructor statics and hooks, and the executable's
//! start registers them and writes the layout words and constructor
//! statics before `main` runs (D-920).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cheby_codegen_clif::record::{CodeRecord, RecordingModule, SymbolLinkage};
use cheby_codegen_clif::{UnitCx, compile_unit, isa, mangle};
use cheby_iface::{DefId, Vis};
use cheby_link::glibc;
use cheby_link::link::LldLine;
use cheby_link::program::{PROGRAM_OBJECT_NAME, ProgramSpec};
use cheby_mir::{MirModule, UnitKind};
use cheby_package::{Manifest, ModulePath, Platform, Target};
use rayon::prelude::*;

use crate::{Cache, CheckOutput, Error, backend, frontend, linker, packs, windows_libs};

/// What `cheby build` builds (D-937).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildOptions {
    /// The module whose `main` is built, such as `my_app::tools::migrate`;
    /// the root module if `None` (D-137, D-464).
    pub module_path: Option<String>,
    /// `-o PATH`, already absolute; `build/native/<name>` under the package
    /// root if `None`, with `.exe` on Windows (D-3163).
    pub output: Option<PathBuf>,
    /// `--platform`: the platform that the executable is for, the host's if
    /// `None` (D-2475). With one the default output is in
    /// `build/<platform>/`, also for the host's (D-2570).
    pub platform: Option<Platform>,
    /// `--deny-warnings`: a warning stops the build before anything is
    /// linked (D-549).
    pub deny_warnings: bool,
    /// `--release`: the executable is compiled in the release profile;
    /// debug by default. Both write the same output path.
    pub profile: crate::Profile,
    /// `--debug-info`: the objects of the link carry full debug info, the
    /// inlined calls and, in the debug profile, the variables with their
    /// types (D-2481, D-2644); line tables only by default (D-259). The
    /// records are the same either way, so it is in no cache key.
    pub debug_info: bool,
}

impl BuildOptions {
    /// The platform of the build when it is not the host's: what changes the
    /// code, its keys and the link.
    fn other_platform(&self) -> Option<Platform> {
        self.platform
            .filter(|&platform| Platform::host() != Some(platform))
    }
}

/// The outcome of [`build_cached`].
#[derive(Debug)]
pub enum BuildOutcome {
    /// Diagnostics with an error (E0053 included), or a denied warning:
    /// nothing was linked.
    CompileFailed(CheckOutput),
    /// A library without a module path: every module compiled, nothing
    /// linked (D-1852). The warnings were printed already.
    Compiled(CheckOutput),
    /// The executable is in place; `output` holds the warnings, printed
    /// before the link.
    Linked {
        output: CheckOutput,
        executable: PathBuf,
    },
}

/// The target `cheby build` builds for (D-937): `requested`, which the
/// manifest must allow, with `cheby check`'s tool error otherwise (D-550),
/// or without `--target`, `native` when the manifest allows it and `js`
/// otherwise. A manifest that cannot be read gives `requested`, or
/// `native`: the build itself then reports the manifest's diagnostics.
///
/// # Errors
///
/// The tool error for a target the manifest leaves out.
pub fn build_target(root: &Path, requested: Option<Target>) -> Result<Target, Error> {
    let mut sources = cheby_diag::SourceMap::new();
    let mut diagnostics = Vec::new();
    let manifest = Manifest::load(root, &mut sources, &mut diagnostics);
    let targets = match manifest {
        Ok(Some(manifest)) if !diagnostics.iter().any(cheby_diag::Diagnostic::is_error) => {
            manifest.targets
        }
        _ => return Ok(requested.unwrap_or(Target::Native)),
    };
    match requested {
        Some(target) if !targets.contains(target) => Err(Error::new(format!(
            "the package does not target `{target}`"
        ))),
        Some(target) => Ok(target),
        None if targets.contains(Target::Native) => Ok(Target::Native),
        None => Ok(Target::Js),
    }
}

/// Builds the package at `root` into an executable through the build
/// cache, as `cheby build` runs it (D-924, D-933, D-937).
///
/// # Errors
///
/// A tool error for a malformed or missing module path or `main` (as
/// `prepare_run`), a missing or stale runtime archive (D-929, D-930), a
/// missing `lld` or a failed link (D-933, D-2754), a program `cheby build` cannot
/// build yet (D-924: one that reaches a constant, until K5a), and on
/// Windows Microsoft's libraries when their terms were not accepted
/// (D-2479); an [`Error`] for internal failures. User layouts and
/// hooks are no refusal: the module records carry them (D-919, D-920).
pub fn build_cached(
    root: &Path,
    options: &BuildOptions,
    cache: &Cache,
) -> Result<BuildOutcome, Error> {
    build_cached_with(root, options, cache, &mut |_| {})
}

/// [`build_cached`], calling `before_link` with the build's warnings once
/// everything but the link has succeeded, so that `cheby build` prints
/// them before the link, which may still fail (D-937).
///
/// # Errors
///
/// As [`build_cached`].
pub fn build_cached_with(
    root: &Path,
    options: &BuildOptions,
    cache: &Cache,
    before_link: &mut dyn FnMut(&CheckOutput),
) -> Result<BuildOutcome, Error> {
    // A library links nothing, so it needs no archive (D-1852).
    if options.module_path.is_none()
        && let Some(name) = library_name(root)
    {
        if options.output.is_some() {
            return Err(Error::new(format!(
                "package `{name}` is a library, so `cheby build` writes a file for `-o` only with the \
                 path of a module with `main`"
            )));
        }
        return build_library(root, options, cache, before_link);
    }
    // The runtime archive first, before any work it would waste (D-929,
    // D-930).
    let other = options.other_platform();
    let archive = match other {
        Some(platform) => packs::find(platform, cache)?,
        None => packs::Archive::Here(runtime_archive(cache)?),
    };
    let check_id = |archive: &Path| {
        cheby_link::archive::check_runtime_id(archive, runtime_id_symbol(other)).map_err(link_error)
    };
    if let packs::Archive::Here(archive) = &archive {
        check_id(archive)?;
    }
    // The linker too: writing the embedded one is part of the build's
    // setting (D-2601).
    let lld = linker::find(linker::Place::Cache(cache))?;
    let (output, built) = match build_objects(root, options, Some(cache))? {
        Objects::CompileFailed(output) => return Ok(BuildOutcome::CompileFailed(output)),
        Objects::Ready { output, built } => (output, built),
    };
    if let Some(dir) = built.executable.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::new(format!("cannot create `{}`: {e}", dir.display())))?;
    }
    before_link(&output);
    // The first build for another platform fetches its pack, once the
    // program has compiled (D-3192).
    let archive = match archive {
        packs::Archive::Here(archive) => archive,
        packs::Archive::ToFetch(pack) => {
            let archive = pack.fetch(cache)?;
            check_id(&archive)?;
            archive
        }
    };
    let system = system_libraries(cache, options.platform.or(Platform::host()))?;
    let _link = crate::phases::span(crate::phases::Phase::Link);
    let records: Vec<(&str, &CodeRecord)> = built
        .records
        .iter()
        .map(|(path, record)| (path.as_str(), record))
        .collect();
    let job = cheby_link::link::LinkJob {
        objects: &built.objects,
        c_objects: &built.c_objects,
        libraries: &built.libraries,
        archive: &archive,
        system: &system,
        output: &built.executable,
        lld: &lld.path,
        debug: Some(cheby_link::dsym::DebugRecords {
            records: &records,
            level: built.debug,
        }),
    };
    match other {
        Some(platform) => cheby_link::link::link_with(&job, link_line(platform)),
        None => cheby_link::link::link(&job),
    }
    .map_err(link_error)?;
    Ok(BuildOutcome::Linked {
        output,
        executable: built.executable,
    })
}

/// The runtime archive a build links (D-2116): the one `CHEBY_RT_ARCHIVE`
/// names, else the one embedded in `cheby` (D-2115), written into the
/// cache, else the one beside the running `cheby` (D-929).
fn runtime_archive(cache: &Cache) -> Result<PathBuf, Error> {
    let override_path = std::env::var_os(cheby_link::archive::ARCHIVE_VAR);
    if let Some(path) =
        cheby_link::archive::named_archive(override_path.as_deref()).map_err(link_error)?
    {
        return Ok(path);
    }
    if let Some(bytes) = cheby_link::archive::embedded() {
        return cache
            .store
            .runtime_archive(
                cheby_runtime::abi::RUNTIME_ID_HEX,
                cheby_link::archive::ARCHIVE_FILE,
                bytes,
            )
            .map_err(|e| {
                Error::new(format!(
                    "cannot write the runtime archive into the cache: {e}"
                ))
            });
    }
    let exe = std::env::current_exe()
        .map_err(|e| Error::new(format!("cannot find the running `cheby`: {e}")))?;
    cheby_link::archive::find_archive(None, &exe).map_err(link_error)
}

/// The symbol that the archive of a build for `other`, or for the host with
/// `None`, must define (D-930, D-3183).
fn runtime_id_symbol(other: Option<Platform>) -> &'static str {
    other
        .and_then(|platform| cheby_runtime::abi::sym::runtime_id_symbol(platform.triple()))
        .unwrap_or(cheby_runtime::abi::sym::RUNTIME_ID_SYMBOL)
}

/// The line of a link for `platform`.
const fn link_line(platform: Platform) -> LldLine {
    match platform {
        Platform::MacosAarch64 => LldLine::MachO,
        Platform::LinuxX86_64 => LldLine::Elf(glibc::Arch::X86_64),
        Platform::LinuxAarch64 => LldLine::Elf(glibc::Arch::Aarch64),
        Platform::WindowsX86_64 | Platform::WindowsAarch64 => LldLine::Coff,
    }
}

/// The libraries of Microsoft that a link for `platform` takes when it is a
/// Windows (D-2479), fetched the first time; none for another platform.
fn system_libraries(cache: &Cache, platform: Option<Platform>) -> Result<Vec<PathBuf>, Error> {
    let arch = match platform {
        Some(Platform::WindowsX86_64) => windows_libs::Arch::X86_64,
        Some(Platform::WindowsAarch64) => windows_libs::Arch::Aarch64,
        Some(Platform::MacosAarch64 | Platform::LinuxX86_64 | Platform::LinuxAarch64) | None => {
            return Ok(Vec::new());
        }
    };
    Ok(windows_libs::windows_libs(cache, arch)?.files())
}

/// The name of the package at `root` if it is a library (D-1851). A manifest
/// that cannot be used gives `None`: the build reports its diagnostics.
fn library_name(root: &Path) -> Option<String> {
    let mut sources = cheby_diag::SourceMap::new();
    match Manifest::load(root, &mut sources, &mut Vec::new()) {
        Ok(Some(manifest)) if manifest.kind == cheby_package::Kind::Library => Some(manifest.name),
        _ => None,
    }
}

/// `cheby build` in a library (D-1852): checks and compiles every module of
/// the package and evaluates its constants, and links nothing.
fn build_library(
    root: &Path,
    options: &BuildOptions,
    cache: &Cache,
    before_link: &mut dyn FnMut(&CheckOutput),
) -> Result<BuildOutcome, Error> {
    let mut out = CheckOutput {
        deny_warnings: options.deny_warnings,
        platform: options.other_platform(),
        ..CheckOutput::default()
    };
    // Every module is checked: the build has no `main` to start from.
    let front = crate::front_end_family(
        root,
        frontend::Mode::Build,
        crate::cache::index::CommandFamily::Build,
        None,
        &mut out,
        Some(cache),
        None,
    )?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, _)) = front.filter(|_| !out.has_errors()) else {
        return Ok(BuildOutcome::CompileFailed(out));
    };
    for (roots, profile) in [
        (backend::Roots::Library, options.profile),
        // Constants are evaluated on debug code in both profiles (D-1767).
        (backend::Roots::Constants, crate::Profile::Debug),
    ] {
        let built = backend::build_reporting(&front, &out.sources, roots, false, false, profile)?;
        if let Err(diagnostics) = built {
            crate::report_back_end(&mut out, diagnostics);
            return Ok(BuildOutcome::CompileFailed(out));
        }
    }
    before_link(&out);
    Ok(BuildOutcome::Compiled(out))
}

/// What [`build_objects`] produced.
pub(crate) enum Objects {
    /// Diagnostics with an error, or a denied warning.
    CompileFailed(CheckOutput),
    /// The objects of the link, and the warnings.
    Ready { output: CheckOutput, built: Built },
}

/// The objects of one link and where the executable goes.
pub(crate) struct Built {
    /// `(module path, object)`: each code unit's object in build order,
    /// then the program object under [`PROGRAM_OBJECT_NAME`].
    pub objects: Vec<(String, Vec<u8>)>,
    /// The package's C objects in `sources` order, the same cache entries
    /// `cheby run` loads (D-940, D-942): linked after the program object.
    pub c_objects: Vec<(String, Vec<u8>)>,
    /// The package's `libraries`, linked as `-l<name>` (D-940).
    pub libraries: Vec<String>,
    /// The executable's absolute path.
    pub executable: PathBuf,
    /// The code units' records with their module paths, which a macOS
    /// executable's `.dSYM` is written from (D-2920). Empty elsewhere: no
    /// other link reads them, and they hold as much as the objects.
    pub records: Vec<(String, CodeRecord)>,
    /// The debug info the build asked for (D-2644).
    pub debug: cheby_link::object::DebugInfo,
    /// Each code unit's module path (std's included) and K8's
    /// `seal::record_hash` of the record the build replayed, in build
    /// order: the same-code test compares them with `cheby run`'s (D-914).
    #[cfg(test)]
    pub record_hashes: Vec<(String, crate::cache::Hash128)>,
}

/// Everything [`build_cached`] does before it looks for the runtime
/// archive and links: the front end, lowering, the code records, the
/// checks before linking, the objects (module documentation).
///
/// With a cache the build is warm (D-1250, N9): its front end checks only
/// what its build needs, and a build that then wants the body of a module
/// it did not check starts again with every module checked, the log back
/// at its mark (D-1256), as `cheby run`'s does.
pub(crate) fn build_objects(
    root: &Path,
    options: &BuildOptions,
    cache: Option<&Cache>,
) -> Result<Objects, Error> {
    match build_once(root, options, cache, true) {
        Err(crate::Restart::Again(mark)) => {
            crate::rollback_log(cache, mark);
            build_once(root, options, cache, false).map_err(crate::Restart::into_error)
        }
        other => other.map_err(crate::Restart::into_error),
    }
}

/// One attempt of [`build_objects`]: `warm` as `cheby run`'s first
/// attempt, or every module checked.
#[expect(
    clippy::too_many_lines,
    reason = "one build's steps in order, as the module documentation lists them"
)]
fn build_once(
    root: &Path,
    options: &BuildOptions,
    cache: Option<&Cache>,
    warm: bool,
) -> Result<Objects, crate::Restart> {
    let mark = crate::log_mark(cache);
    let other = options.other_platform();
    let mut out = CheckOutput {
        deny_warnings: options.deny_warnings,
        platform: other,
        ..CheckOutput::default()
    };
    let front = crate::front_end_family(
        root,
        frontend::Mode::Build,
        crate::cache::index::CommandFamily::Build,
        None,
        &mut out,
        cache,
        warm.then_some((false, options.module_path.as_deref(), options.profile)),
    )?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok(Objects::CompileFailed(out));
    };
    let path = match &options.module_path {
        Some(text) => crate::parse_module_path(text)
            .ok_or_else(|| Error::new(format!("`{text}` is not a module path")))?,
        None => ModulePath::root(&package),
    };
    let module = front
        .local_module(&path)
        .ok_or_else(|| Error::new(format!("there is no module `{path}` in this package")))?;
    let main = front
        .main_of(module)
        .ok_or_else(|| Error::new(format!("module `{path}` has no `main` function")))?;
    let executable = match &options.output {
        Some(output) => output.clone(),
        None => default_output(root, options, &package, &path),
    };
    let mir = backend::mir_options_for(options.profile, other)?;
    // A warm build that wants a hit's body starts again (D-1256).
    let again = || warm && front.wanted_body();
    // D-914, D-1250 (N9): the units come through `cheby run`'s code records,
    // under its kind and keys: a package unit whose record hits is not
    // lowered, std's units come from std's code records (D-1264), and every
    // lookup is logged as `cheby run`'s are. A record that imports a symbol
    // D-943's build resolver cannot find is lowered after all, so E0053 is
    // decided on its MIR. D-1285.
    let build_resolver =
        BuildResolver::new(front.native_libraries(), SystemNames::new(other, cache));
    let found = |symbol: &str| build_resolver.resolves(symbol);
    let reading = backend::Reading {
        code: true,
        jit: true,
        resolves: Some(&found),
        reuse: false,
        records: true,
    };
    // A release build that folds its constants evaluates them before it
    // optimizes, in the module and with the options of `constant_images`
    // below, and reports them there (design T10).
    let first = backend::ConstsFirst {
        codegen: backend::codegen_options(mir, false),
        mir,
        dump: None,
        scope: backend::command_scope(),
    };
    let mut lowered = match backend::lower_reading_first(
        &front,
        &out.sources,
        &backend::Roots::Main(main),
        mir,
        backend::command_scope(),
        reading,
        &first,
    ) {
        Err(_) if again() => return Err(crate::Restart::Again(mark)),
        lowered => lowered.map_err(Error::from)?,
    };
    let consts_first = lowered.consts_first.take();
    let compiled = compile_lowered(&front, &lowered, main.def, mir)?;
    // D-943: E0053 for the symbols reached functions name and the build
    // resolver cannot find; a stub in the program object for each one
    // only unreached functions of whole modules name.
    let reached = backend::reached_symbols(&lowered);
    let (missing, stubs): (Vec<String>, Vec<String>) =
        unresolved_symbols(&compiled.records, &compiled.entries, &build_resolver)
            .into_iter()
            .partition(|symbol| reached.contains(symbol));
    if !missing.is_empty() {
        let diagnostics = backend::unresolved(&front, &missing).map_err(Error::from)?;
        crate::report_back_end(&mut out, diagnostics);
        return Ok(Objects::CompileFailed(out));
    }
    // As under `cheby run`, the fresh units' records are stored once the
    // program has no E0053, before its constants (D-914): `cheby run` after
    // `cheby build` then misses nothing.
    store_fresh(&front, &compiled);
    // D-978, D-979: the constants `main` reaches go into the program object
    // as images, which the executable's start installs (D-924): K5b's
    // entries where they hit, so a warm build evaluates nothing and builds
    // no evaluation module (D-977, D-1261), and the misses evaluated in a
    // module of their own on `plain` code as under `cheby run`.
    // D-1286.
    let images = match backend::constant_images(&front, &out.sources, &lowered, mir, consts_first) {
        Err(_) if again() => return Err(crate::Restart::Again(mark)),
        images => images.map_err(Error::from)?,
    };
    let images = match images {
        Ok(images) => images,
        Err(diagnostics) => {
            crate::report_back_end(&mut out, diagnostics);
            return Ok(Objects::CompileFailed(out));
        }
    };
    let constants = cheby_runtime::consteval::image::encode_table(&images);
    let stacks = Stacks {
        main_stack: front.main_stack,
        fiber_stack: front.fiber_stack,
        unwind_edges: mir.unwind_edges,
        codegen: build_codegen(mir),
        debug: if options.debug_info {
            cheby_link::object::DebugInfo::Full
        } else {
            cheby_link::object::DebugInfo::Lines
        },
    };
    let objects = write_objects(
        &compiled,
        &mangle::entry_main(&path.to_string()),
        stacks,
        &stubs,
        &constants,
    )?;
    #[cfg(test)]
    let record_hashes = compiled
        .code
        .iter()
        .zip(&compiled.records)
        .map(|(unit, record)| {
            (
                unit.path.to_owned(),
                crate::cache::seal::record_hash(record),
            )
        })
        .collect();
    let records = if options.platform.or(Platform::host()) == Some(Platform::MacosAarch64) {
        compiled
            .code
            .iter()
            .map(|unit| unit.path.to_owned())
            .zip(compiled.records)
            .collect()
    } else {
        Vec::new()
    };
    Ok(Objects::Ready {
        output: out,
        built: Built {
            objects,
            c_objects: front.all_native().flat_map(|n| n.objects.clone()).collect(),
            libraries: link_libraries(&front),
            executable,
            records,
            debug: stacks.debug,
            #[cfg(test)]
            record_hashes,
        },
    })
}

/// The code records of one build: each code unit's, in build order, and
/// the entries unit's.
pub(crate) struct Compiled<'a> {
    pub code: Vec<CodeUnit<'a>>,
    pub records: Vec<CodeRecord>,
    pub entries: CodeRecord,
}

/// A code unit of [`Compiled`].
pub(crate) struct CodeUnit<'a> {
    /// Its module path.
    pub path: &'a str,
    /// For a package unit compiled fresh, the code key its record is
    /// stored under (`cheby run`'s, D-914); `None` for a unit from the
    /// store, a std unit or a build without a cache.
    store: Option<&'a crate::cache::Key>,
}

/// Compiles every code unit of `units` alone into its record as a JIT
/// host does ([`fresh_records`]), in parallel and taken in build order
/// (D-917, D-264), and the entries unit alone into its own (D-1110): a
/// build without the cache's lowering, for tests of the records.
#[cfg(test)]
pub(crate) fn compile_records<'a>(
    front: &frontend::Frontend,
    units: &'a [MirModule],
    main: DefId,
    mir: cheby_mir::MirOptions,
) -> Result<Compiled<'a>, Error> {
    let codegen = build_codegen(mir);
    let code: Vec<&MirModule> = units
        .iter()
        .filter(|unit| matches!(unit.unit, UnitKind::Code(_)))
        .collect();
    let entries = units
        .iter()
        .find(|unit| unit.unit == UnitKind::Entries)
        .ok_or_else(|| Error::from(cheby_iface::Ice::new("the build lowered no entries unit")))?;
    let records = fresh_records(&code, &codegen)?;
    let entries = entries_record(entries, &entries_cx(front, units, main), &codegen)?;
    Ok(Compiled {
        code: code
            .iter()
            .map(|unit| CodeUnit {
                path: &unit.path,
                store: None,
            })
            .collect(),
        records,
        entries,
    })
}

/// The records of a lowering through the cache ([`backend::lower_reading`]),
/// in build order ([`backend::Lowered::order`]): each unit from the store
/// as it is, each fresh code unit compiled alone as a JIT host compiles it
/// ([`fresh_records`]), so an executable's code is the code `cheby run`
/// loads (D-914), and the entries unit compiled alone under D-1110's rule
/// (it is never stored, D-964).
fn compile_lowered<'a>(
    front: &frontend::Frontend,
    lowered: &'a backend::Lowered,
    main: DefId,
    mir: cheby_mir::MirOptions,
) -> Result<Compiled<'a>, Error> {
    let codegen = build_codegen(mir);
    let mut fresh: Vec<&MirModule> = Vec::new();
    let mut entries = None;
    for placed in &lowered.order {
        if let backend::Placed::Fresh(i) = placed {
            let unit = lowered
                .units
                .get(*i)
                .ok_or_else(|| Error::from(cheby_iface::Ice::new("a lowered unit went missing")))?;
            match unit.unit {
                UnitKind::Code(_) => fresh.push(unit),
                UnitKind::Entries => entries = Some(unit),
                UnitKind::Tests(_) => {
                    return Err(cheby_iface::Ice::new("a build lowered a tests unit").into());
                }
            }
        }
    }
    let entries = entries
        .ok_or_else(|| Error::from(cheby_iface::Ice::new("the build lowered no entries unit")))?;
    let mut compiled = fresh_records(&fresh, &codegen)?.into_iter();
    let mut code = Vec::with_capacity(lowered.order.len());
    let mut records = Vec::with_capacity(lowered.order.len());
    for placed in &lowered.order {
        match placed {
            backend::Placed::Cached { unit, path, record } => {
                if !matches!(unit, UnitKind::Code(_)) {
                    return Err(cheby_iface::Ice::new("a build loaded a tests unit").into());
                }
                code.push(CodeUnit { path, store: None });
                records.push(record.clone());
            }
            backend::Placed::Fresh(i) => {
                let Some(unit) = lowered.units.get(*i) else {
                    continue;
                };
                if unit.unit == UnitKind::Entries {
                    continue;
                }
                let record = compiled.next().ok_or_else(|| {
                    Error::from(cheby_iface::Ice::new("a fresh unit was not compiled"))
                })?;
                code.push(CodeUnit {
                    path: &unit.path,
                    store: crate::code_cache::unit_key(lowered, unit).map(|(_, key)| key),
                });
                records.push(record);
            }
        }
    }
    let entries = entries_record(entries, &entries_cx(front, &lowered.units, main), &codegen)?;
    Ok(Compiled {
        code,
        records,
        entries,
    })
}

/// The code-generation options of every unit a build compiles, the
/// entries unit's included: a JIT host's (`cheby_jit`'s `Jit::configured`),
/// whose `checked_rc` follows the runtime's poisoning mode (`CHEBY_RT_POISON=1`
/// in a debug toolchain, D-565). The code keys hold that mode
/// (`checked_counts`), so a build under poisoning reads and writes the
/// checked records `cheby run` does, and its program object's local copies
/// of the trampolines equal the std records' (D-918). D-1285.
pub(crate) fn build_codegen(mir: cheby_mir::MirOptions) -> cheby_codegen_clif::CodegenOptions {
    cheby_codegen_clif::CodegenOptions {
        checked_rc: cheby_jit::JitOptions::from_env().checked_rc,
        ..backend::codegen_options(mir, false)
    }
}

/// D-1110's answer for the entries unit of `units` with `main`: the
/// interfaces' non-`priv` items and every def another unit names.
fn entries_cx<'a>(
    front: &'a frontend::Frontend,
    units: &[MirModule],
    main: DefId,
) -> NamedOutside<'a> {
    NamedOutside {
        front,
        named: named_outside(units, main),
    }
}

/// [`entries_cx`]'s answer.
struct NamedOutside<'a> {
    front: &'a frontend::Frontend,
    named: BTreeSet<DefId>,
}

impl NamedOutside<'_> {
    fn contains(&self, def: DefId) -> bool {
        self.named.contains(&def) || front_named(self.front, def)
    }
}

/// `units`, code units, each compiled alone into its record as a JIT host
/// compiles a unit of its first batch (`cheby_jit`'s `compile_units`):
/// every item global hidden (D-1220) and an empty seed, in parallel on
/// rayon's global pool and taken in the order given (D-923, D-264). The
/// record is then the one `cheby run` stores under the unit's code key
/// (D-914), whichever command compiled it. D-1285: this
/// replaces D-1220's "`cheby build` keeps D-1110's rule" for code units.
pub(crate) fn fresh_records(
    units: &[&MirModule],
    codegen: &cheby_codegen_clif::CodegenOptions,
) -> Result<Vec<CodeRecord>, Error> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let isa = isa::isa_of(codegen).map_err(|e| Error::new(e.to_string()))?;
    let seed = cheby_codegen_clif::jit_unit::Seed::default();
    let jobs: Vec<(&MirModule, Option<&cheby_codegen_clif::jit_unit::Seed>)> =
        units.iter().map(|&unit| (unit, Some(&seed))).collect();
    let ucx = UnitCx {
        named_outside: &|_| true,
    };
    cheby_codegen_clif::jit_unit::records_for_jit(&isa, &jobs, &ucx, codegen)
        .into_iter()
        .map(|unit| {
            unit.map(|unit| unit.record)
                .map_err(|e| Error::new(e.to_string()))
        })
        .collect()
}

/// Stores the record of each package unit `compiled` compiled fresh under
/// its code key, behind the command (D-1138), as `cheby run`'s JIT does
/// (`code_cache.rs`).
fn store_fresh(front: &frontend::Frontend, compiled: &Compiled<'_>) {
    let Some(sink) = crate::borrowing::sink(front) else {
        return;
    };
    // In parallel: a record is encoded and hashed twice.
    compiled
        .code
        .par_iter()
        .zip(&compiled.records)
        .for_each(|(unit, record)| {
            if let Some(key) = &unit.store {
                sink.code_store(key, record);
            }
        });
}

/// D-943's build resolver over the program's records: the runtime's
/// exported names, then the package's shared library, then the archive's
/// system libraries ([`SystemNames`]), each answer remembered.
struct BuildResolver<'a> {
    runtime: BTreeSet<&'static str>,
    /// The packages' shared libraries, in build order.
    packages: Vec<std::sync::Arc<cheby_jit::NativeLibrary>>,
    system: SystemNames<'a>,
    known: std::sync::Mutex<std::collections::BTreeMap<String, bool>>,
}

impl<'a> BuildResolver<'a> {
    fn new(
        packages: Vec<std::sync::Arc<cheby_jit::NativeLibrary>>,
        system: SystemNames<'a>,
    ) -> Self {
        Self {
            runtime: cheby_runtime::symbols()
                .iter()
                .map(|(name, _)| *name)
                .collect(),
            packages,
            system,
            known: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    /// Whether the link would find `symbol`.
    fn resolves(&self, symbol: &str) -> bool {
        if self.runtime.contains(symbol)
            || self
                .packages
                .iter()
                .any(|library| library.lookup(symbol).is_some())
        {
            return true;
        }
        let Ok(mut known) = self.known.lock() else {
            return self.system.defines(symbol);
        };
        if let Some(&found) = known.get(symbol) {
            return found;
        }
        let found = self.system.defines(symbol);
        known.insert(symbol.to_owned(), found);
        found
    }
}

/// Whether a system library of the link, or the runtime in its place
/// (D-3158), defines `symbol`.
fn linked(symbol: &str) -> bool {
    cheby_runtime::c_library::supplied(symbol).is_some()
        || cheby_link::native_libs::undefined(&[symbol]).is_empty()
}

/// The C names that a link for a platform finds in the system's libraries:
/// the last step of [`BuildResolver`].
struct SystemNames<'a> {
    /// The platform when it is not the host's.
    other: Option<Platform>,
    cache: Option<&'a Cache>,
    /// The names of Microsoft's libraries, read for the first name that is
    /// looked up in a build for Windows from another host.
    windows: std::sync::OnceLock<Option<BTreeSet<String>>>,
}

impl<'a> SystemNames<'a> {
    const fn new(other: Option<Platform>, cache: Option<&'a Cache>) -> Self {
        Self {
            other,
            cache,
            windows: std::sync::OnceLock::new(),
        }
    }

    /// Whether the link finds `symbol`. For another platform this reads what
    /// `cheby` knows of it (D-3185): glibc's list for a Linux, and Microsoft's
    /// libraries for a Windows, where a set that cannot be had leaves the
    /// error to the link, which needs it too. Nothing here lists the names of
    /// macOS, so its loader reports a missing one when the program starts.
    fn defines(&self, symbol: &str) -> bool {
        let Some(platform) = self.other else {
            return linked(symbol);
        };
        match platform {
            Platform::MacosAarch64 => true,
            Platform::LinuxX86_64 => glibc::defines(symbol, glibc::Arch::X86_64),
            Platform::LinuxAarch64 => glibc::defines(symbol, glibc::Arch::Aarch64),
            Platform::WindowsX86_64 | Platform::WindowsAarch64 => {
                let names = self.windows.get_or_init(|| {
                    let files = system_libraries(self.cache?, Some(platform)).ok()?;
                    cheby_link::windows::library_names(&files).ok()
                });
                cheby_runtime::c_library::SUPPLIED
                    .iter()
                    .any(|(name, _)| *name == symbol)
                    || names.as_ref().is_none_or(|names| names.contains(symbol))
            }
        }
    }
}

/// The system libraries of every package, each once (D-1888), a package's
/// before those of the packages it depends on, as a linker wants them.
fn link_libraries(front: &frontend::Frontend) -> Vec<String> {
    let packages: Vec<&[String]> = front
        .all_native()
        .map(|native| native.libraries.as_slice())
        .collect();
    link_order(packages.into_iter().rev())
}

/// The libraries of `packages` in order, a repeated one only where it is
/// last: a static archive answers only what is linked before it.
pub(crate) fn link_order<'a>(
    packages: impl DoubleEndedIterator<Item = &'a [String]>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for library in packages.flatten().rev() {
        if !out.contains(library) {
            out.push(library.clone());
        }
    }
    out.reverse();
    out
}

/// What the program image takes from the package and the build.
#[derive(Clone, Copy)]
struct Stacks {
    main_stack: u64,
    fiber_stack: u64,
    unwind_edges: bool,
    /// The build's code generation options, whose platform and level every
    /// object is written with.
    codegen: cheby_codegen_clif::CodegenOptions,
    /// The DWARF each replayed record gets (D-2644, D-2645).
    debug: cheby_link::object::DebugInfo,
}

/// The objects of the link: each record replayed under its module path,
/// in build order, then the program object (D-915) with D-943's `stubs`
/// (sorted) and the constants table `constants` (D-979). Debug toolchains
/// first run D-918's check over the local copies.
fn write_objects(
    compiled: &Compiled<'_>,
    entry: &str,
    stacks: Stacks,
    stubs: &[String],
    constants: &[u8],
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let mut copies: Vec<(&str, &CodeRecord)> = compiled
        .code
        .iter()
        .zip(&compiled.records)
        .map(|(unit, record)| (unit.path, record))
        .collect();
    copies.push((PROGRAM_OBJECT_NAME, &compiled.entries));
    // One profile per link: a release record calls its callees' masked
    // symbols, which only release records define.
    cheby_link::link::check_profiles(&copies).map_err(link_error)?;
    if cfg!(debug_assertions) {
        cheby_link::link::check_copies(&copies).map_err(link_error)?;
    }
    let new_isa = || isa::isa_of(&stacks.codegen).map_err(|e| Error::new(e.to_string()));
    let mut objects = Vec::with_capacity(compiled.records.len().saturating_add(1));
    let mut module_records = Vec::with_capacity(compiled.records.len());
    for (unit, record) in compiled.code.iter().zip(&compiled.records) {
        let isa = new_isa()?;
        let object = cheby_link::object::replay_with(record, isa, unit.path, stacks.debug)
            .map_err(link_error)?;
        objects.push((unit.path.to_owned(), object));
        module_records.push(mangle::module_record(unit.path));
    }
    let spec = ProgramSpec {
        module_records: &module_records,
        entry,
        runtime_id: runtime_id_symbol(stacks.codegen.platform),
        main_stack: stacks.main_stack,
        fiber_stack: stacks.fiber_stack,
        unwind_edges: stacks.unwind_edges,
        stubs,
        constants,
    };
    let isa = new_isa()?;
    let program =
        cheby_link::program::program_object(isa, &spec, &compiled.entries).map_err(link_error)?;
    objects.push((PROGRAM_OBJECT_NAME.to_owned(), program));
    Ok(objects)
}

/// Where the executable goes without `-o`: `build/native/`, or
/// `build/<platform>/` with `--platform` (D-937, D-2570).
fn default_output(
    root: &Path,
    options: &BuildOptions,
    package: &str,
    path: &ModulePath,
) -> PathBuf {
    let platform = options.platform.or(Platform::host());
    let name = executable_name(
        package,
        options.module_path.is_some(),
        path,
        platform.is_some_and(Platform::is_windows),
    );
    root.join("build")
        .join(options.platform.map_or("native", Platform::name))
        .join(name)
}

/// The executable's file name under `build/native/` (D-937): the
/// package's name for the root module, else the module path with `::`
/// replaced by `-`, which no path segment holds, and for Windows `.exe`
/// (D-3163).
fn executable_name(package: &str, module_given: bool, path: &ModulePath, windows: bool) -> String {
    let name = if module_given {
        path.to_string().replace("::", "-")
    } else {
        package.to_owned()
    };
    name + if windows { ".exe" } else { "" }
}

/// The front end's answer of D-1110: an item that is
/// not `priv` may be named by another unit; so may a def without an
/// interface item (a test).
fn front_named(front: &frontend::Frontend, def: DefId) -> bool {
    front
        .set
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .is_none_or(|item| item.vis != Vis::Priv)
}

/// The defs other units name besides [`front_named`]'s
/// (D-1110): `main`, which the entries unit calls,
/// the constants the program reaches, whose initializers it calls, and
/// every item of a module that the module's own tests unit names (a
/// build has no tests unit today, D-924).
fn named_outside(units: &[MirModule], main: DefId) -> BTreeSet<DefId> {
    let mut named = BTreeSet::from([main]);
    for unit in units {
        match unit.unit {
            UnitKind::Entries => named.extend(unit.names.iter().map(|n| n.def)),
            UnitKind::Tests(module) => named.extend(
                unit.names
                    .iter()
                    .map(|n| n.def)
                    .filter(|def| def.module == module),
            ),
            UnitKind::Code(_) => {}
        }
    }
    named
}

/// The entries unit compiled alone into a record that is never cached
/// (D-964): its thunks and trampolines are local.
fn entries_record(
    unit: &MirModule,
    named: &NamedOutside<'_>,
    codegen: &cheby_codegen_clif::CodegenOptions,
) -> Result<CodeRecord, Error> {
    let ucx = UnitCx {
        named_outside: &|def: DefId| named.contains(def),
    };
    let isa = isa::isa_of(codegen).map_err(|e| Error::new(e.to_string()))?;
    let mut module = RecordingModule::new(isa);
    module.set_profile(codegen.profile);
    compile_unit(&mut module, unit, &ucx, codegen).map_err(|e| Error::new(e.to_string()))?;
    module.finish().map_err(|e| Error::new(e.to_string()))
}

/// The native symbols the records import that D-943's build resolver
/// cannot find, sorted: every imported name outside the generated ones
/// (`cb$…`) is a runtime or foreign symbol, named only by an import word
/// (D-917).
fn unresolved_symbols(
    records: &[CodeRecord],
    entries: &CodeRecord,
    resolver: &BuildResolver<'_>,
) -> Vec<String> {
    let foreign: BTreeSet<&str> = records
        .iter()
        .chain(std::iter::once(entries))
        .flat_map(|record| &record.symbols)
        .filter(|symbol| {
            symbol.linkage == SymbolLinkage::Import && !symbol.name.starts_with(mangle::PREFIX)
        })
        .map(|symbol| symbol.name.as_str())
        .collect();
    foreign
        .into_iter()
        .filter(|symbol| !resolver.resolves(symbol))
        .map(str::to_owned)
        .collect()
}

/// A failure of `cheby_link`: a tool error's text as it is, an internal
/// failure as an internal error.
#[expect(
    clippy::needless_pass_by_value,
    reason = "passed to `map_err`, which hands over the error"
)]
pub(crate) fn link_error(error: cheby_link::LinkError) -> Error {
    if error.is_tool_error() {
        Error::new(error.to_string())
    } else {
        Error::from(cheby_iface::Ice::new(error.to_string()))
    }
}
