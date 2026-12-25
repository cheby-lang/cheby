//! The link (D-933, D-934, D-2475): the module objects, the program object
//! and the runtime archive become an executable, linked by `lld` alone
//! (D-2474, D-3180). No other program links, and a C compiler takes part
//! only when the link has C code or `libraries` ([`crate::host_libs`]).
//!
//! Each line is an [`LldLine`]. Every one takes the module objects in
//! build order, the program object, the package's C objects in `sources`
//! order, the runtime archive, the package's `libraries` in manifest order,
//! then the system's libraries (D-1112, D-1198), and:
//!
//! - Linux ([`lld_flags`], D-2754): the start object `cb$crt.o`
//!   ([`crt::start_object`], D-2756) comes first, and the system's libraries
//!   are `stubs/<soname>`, a stub of each of D-1113's libraries that the
//!   link needs, from the table of [`glibc`] and the names a package's
//!   `@external` adds ([`stubs::stub_library`], D-2755, D-2761). Weak names
//!   newer than glibc 2.28 stay null (D-2757).
//! - macOS ([`macho::lld_flags`], D-2792 to D-2795): the system's libraries
//!   are the text stubs that [`crate::macho`] writes from the names that the
//!   objects and the archive import, `stubs/libSystem.tbd` and, when the
//!   link imports a name of libiconv, `stubs/libiconv.tbd`. `ld64.lld`
//!   writes the ad-hoc signature and `LC_UUID` itself, and its map file goes
//!   into the objects' directory, from which and the link's code records the
//!   `.dSYM` is written ([`LinkJob::debug`], [`crate::dsym`], D-2920 to
//!   D-2925). The two are staged and moved into place together (D-2921).
//! - Windows ([`crate::windows`], D-3163): the libraries are Microsoft's,
//!   and `lld-link` writes the PDB, which is staged and moved as a `.dSYM`
//!   is (D-3211).
//!
//! With full debug info a link for Linux or Windows has one object more,
//! which brings the formatters for debuggers ([`crate::debuggers`], D-3220).
//!
//! A link with C code or `libraries` on Linux or macOS takes the system's
//! own libraries in place of the stubs, from the directories of the host's
//! C compiler, since C code was compiled against that system's headers and
//! may import any name of it (D-2477, D-3181). So does a `--cfg
//! cheby_sanitize` build, whose sanitizer's runtime joins the line
//! ([`sanitizer_args`], D-1337).
//!
//! What holds for every line:
//!
//! - The objects are written into a fresh private temporary directory, each
//!   named after its module path (`m.hello_world.o`, `m.std%%%%io.o`; the
//!   program object `m.cb$program.o`), and `lld` runs in that directory with relative
//!   names, so no path of the build reaches the command line but the
//!   archive's and the output's, and with C code the libraries' directories.
//!   The variables that would change what `lld` does are removed from its
//!   environment (D-264).
//! - The linker writes into a fresh private directory created inside the
//!   output directory, under the output's final basename, since `LC_UUID`
//!   and the signature's identifier are derived from it (D-933, D-934); the
//!   file is then renamed into place, on one file system. Both directories
//!   are removed on every path that returns or unwinds; a signal that takes
//!   its default action (Ctrl-C, SIGTERM) during the link ends the process
//!   without removing them, as D-1127 says of temporary caches.
//! - So, on D-1127's model, right before creating either directory the
//!   link deletes the directories of that pattern whose process is dead
//!   (`sweep_dead`): in the temporary directory every
//!   `cheby-objects-<pid>-<n>`, and in the output directory every
//!   `.cheby-link-<pid>-<n>`, that is a directory (a symbolic link is never
//!   followed or deleted), that the effective user owns, whose `pid` is
//!   not this process's, and whose process no longer exists (`kill(pid,
//!   0)` fails with `ESRCH`). This process's directories, a live
//!   process's, another user's and anything else are never touched, and
//!   every failure is ignored: the sweep only tidies up, and runs on every
//!   link, also one that fails later. A process in another pid namespace
//!   that shares the directory looks dead, and its directories may go
//!   (D-1127). On Windows the owner of the directory is asked for, and a
//!   process that cannot be opened because there is none is gone (D-3172).
//! - An `lld` that cannot be started and a failed link are tool errors that
//!   show the linker's output, which is never parsed (D-933).
//!
//! [`check_copies`] is D-918's check over the copies of a link, which
//! `cheby build` runs in debug toolchains before linking.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use cheby_codegen_clif::record::{CodeRecord, RecordContents, SymbolLinkage};

use crate::dsym::{self, DebugRecords, MAP_FILE};
use crate::dwarf::DebugInfo;
use crate::glibc::{self, Arch, Library};
use crate::host_libs::HostLibs;
use crate::linker::Flavor;
use crate::own_dir::{create_private, is_own_directory, process_alive};
use crate::stubs::{self, StubEntry};
use crate::{LinkError, crt, debuggers, macho, pdb, windows};

/// The environment variables removed from the C compiler's environment
/// (D-933).
pub const REMOVED_VARS: [&str; 5] = ["CC", "LD", "CFLAGS", "LDFLAGS", "MACOSX_DEPLOYMENT_TARGET"];

/// The C compiler of `[native]` sources, looked up in `PATH` (D-933).
pub const CC: &str = "cc";

/// The prefix of the objects' directory in the temporary directory
/// (D-1112).
pub(crate) const OBJECTS_PREFIX: &str = "cheby-objects";

/// The prefix of the staging directory in the output directory (D-1112).
pub(crate) const STAGING_PREFIX: &str = ".cheby-link";

/// What one link takes.
#[derive(Clone, Copy, Debug)]
pub struct LinkJob<'a> {
    /// `(module path, object bytes)`: the module objects in build order,
    /// then the program object under
    /// [`crate::program::PROGRAM_OBJECT_NAME`].
    pub objects: &'a [(String, Vec<u8>)],
    /// The package's C objects, in `sources` order, linked after the
    /// program object (D-940, D-1198): `(source, object
    /// bytes)`, the source only naming nothing but the object's place in
    /// the list.
    pub c_objects: &'a [(String, Vec<u8>)],
    /// The package's `libraries`, before the system's own (D-940, D-1198).
    pub libraries: &'a [String],
    /// The runtime archive, checked with
    /// [`crate::archive::check_runtime_id`] by the caller.
    pub archive: &'a Path,
    /// The libraries of Microsoft that a link for Windows takes, each by
    /// its path, in their order (D-3130); empty for every other link.
    pub system: &'a [PathBuf],
    /// The executable to write: an absolute path whose directory exists.
    pub output: &'a Path,
    /// The `lld` that links, of any file name (D-2601).
    pub lld: &'a Path,
    /// What the `.dSYM` of an executable for macOS is written from
    /// (D-2920), or `None` for a link that writes none. A link for Windows
    /// writes its PDB with it, from the objects alone (D-3211). A link for
    /// Linux writes neither: its executable carries the objects' DWARF.
    pub debug: Option<DebugRecords<'a>>,
}

/// The sanitizer's runtime in the toolchain of a `--cfg cheby_sanitize`
/// build, from `build.rs`, and `None` in every other build (D-1337).
pub const SANITIZER_RUNTIME: Option<&str> = option_env!("CHEBY_SANITIZER_RUNTIME");

/// What the link line takes for the sanitizer's `runtime`, before the
/// inputs (D-1337). The archive's instrumented code needs it, and rustc
/// leaves it out of a staticlib. On Linux it is a static archive, taken
/// whole so that its interceptors are linked, and ahead of libc, which
/// they stand in front of. On macOS it is a shared library, found through
/// an rpath. Nothing with `None`, so other builds link as D-933 says.
#[must_use]
pub fn sanitizer_args(line: LldLine, runtime: Option<&str>) -> Vec<String> {
    let Some(runtime) = runtime else {
        return Vec::new();
    };
    match line {
        LldLine::Elf(_) => vec![
            "--whole-archive".to_owned(),
            runtime.to_owned(),
            "--no-whole-archive".to_owned(),
        ],
        LldLine::MachO => {
            let dir = Path::new(runtime)
                .parent()
                .map_or_else(String::new, |dir| dir.display().to_string());
            vec![runtime.to_owned(), "-rpath".to_owned(), dir]
        }
        LldLine::Coff => Vec::new(),
    }
}

/// [`SANITIZER_RUNTIME`] in a link on `line`: only one for the host has it.
pub(crate) fn sanitizer(line: LldLine) -> Option<&'static str> {
    SANITIZER_RUNTIME.filter(|_| LldLine::host() == Some(line))
}

/// The line of a link, by the format of the executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LldLine {
    /// Linux with glibc: D-2754's line for the architecture, with the
    /// start object and the ELF stubs.
    Elf(Arch),
    /// macOS on arm64: D-2792's line, with the text stubs of
    /// [`crate::macho`].
    MachO,
    /// Windows: D-3163's line, with [`LinkJob::system`].
    Coff,
}

impl LldLine {
    /// The host's line: Windows, macOS on arm64, or Linux with glibc on
    /// x86-64 or aarch64; `None` on any other host.
    #[must_use]
    pub const fn host() -> Option<Self> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Some(Self::MachO);
        }
        if cfg!(windows) {
            return Some(Self::Coff);
        }
        match Arch::host() {
            Some(arch) => Some(Self::Elf(arch)),
            None => None,
        }
    }
}

/// Whether `job` links the system's own libraries on `line` (module
/// documentation): it has C code, `libraries` or a sanitizer's runtime. A
/// link for Windows never does: its libraries come with the job.
#[must_use]
pub fn needs_host_libs(job: &LinkJob<'_>, line: LldLine) -> bool {
    line != LldLine::Coff
        && !(job.c_objects.is_empty() && job.libraries.is_empty() && sanitizer(line).is_none())
}

/// The directory in the objects' directory that holds the stub libraries
/// of a link without C code (D-2755).
pub const STUBS_DIR: &str = "stubs";

/// The variables of `lld`'s that a caller's environment must not set: each
/// would change what it writes or where (D-264).
pub const LLD_REMOVED_VARS: [&str; 3] = ["LLD_REPRODUCE", "LLD_IN_TEST", "LLD_VERSION"];

/// What a Linux executable's `.comment` says of its linker, by
/// `LLD_VERSION` (D-3247). `lld` itself writes its version with the place its
/// own source came from, which is another one for each platform it is built
/// for, and an executable is the same bytes from every host (D-2491).
pub const LLD_COMMENT: &str = "Linker: LLD";

/// The flags of D-2754's line for `arch`, before the output and the
/// inputs: D-1112's flags, the emulation, the dynamic loader and the hash
/// table's style.
///
/// `-z start-stop-gc` keeps the program object's `__start_`/`__stop_`
/// references from keeping the record entries' sections, and so every
/// function, alive (D-1253). It applies to the whole line, so the package's
/// own C objects and the archive's members link under it too: a section of
/// C code that is read only through those symbols may be dropped, while
/// `cheby run`'s shared library (no GC, `crate::shlib`) keeps it. Package
/// C code marks such entries `__attribute__((retain))` (D-1288, D-1306,
/// §12.5.4).
#[must_use]
pub fn lld_flags(arch: Arch) -> Vec<String> {
    let mut flags = vec![
        "-m".to_owned(),
        arch.emulation().to_owned(),
        "-pie".to_owned(),
        "--dynamic-linker".to_owned(),
        arch.interpreter().to_owned(),
        "--hash-style=gnu".to_owned(),
    ];
    flags.extend(
        [
            "--gc-sections",
            "-z",
            "start-stop-gc",
            "--eh-frame-hdr",
            "-z",
            "relro",
            "-z",
            "now",
            "--build-id=sha1",
        ]
        .map(str::to_owned),
    );
    flags
}

/// The command that links `names` (the objects' files in `objects`, in
/// order) with `job`'s archive into `staged` for `arch` (D-2754): the
/// start object first, then the objects, the archive and `system`, what
/// [`stub_args`] or [`HostLibs::elf_args`] gives.
#[must_use]
pub fn lld_command(
    arch: Arch,
    job: &LinkJob<'_>,
    objects: &Path,
    staged: &Path,
    names: &[String],
    system: &[OsString],
) -> Command {
    let mut cmd = crate::linker::command(job.lld, Flavor::Elf);
    for var in LLD_REMOVED_VARS {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .env("LLD_VERSION", LLD_COMMENT)
        .args(lld_flags(arch))
        .args(sanitizer_args(
            LldLine::Elf(arch),
            sanitizer(LldLine::Elf(arch)),
        ))
        .arg("-o")
        .arg(staged)
        .arg(crt::OBJECT_NAME)
        .args(names)
        .arg(job.archive)
        .args(system);
    cmd
}

/// The arguments for `stubs`, the stub libraries' files, in
/// [`Library::ALL`]'s order, each needed only if the link uses it.
#[must_use]
pub fn stub_args(stubs: &[String]) -> Vec<OsString> {
    std::iter::once("--as-needed")
        .chain(stubs.iter().map(String::as_str))
        .map(OsString::from)
        .collect()
}

/// The stub libraries of a link without C code for `arch`, each with its
/// soname (D-2755): the rows of [`glibc::STUB_SYMBOLS`] and `foreign`, in
/// [`Library::ALL`]'s order, leaving out a library with no name.
#[must_use]
pub fn stub_libraries(
    arch: Arch,
    foreign: &[(Library, StubEntry)],
) -> Vec<(&'static str, Vec<u8>)> {
    Library::ALL
        .iter()
        .filter_map(|&library| {
            let entries: Vec<StubEntry> = glibc::STUB_SYMBOLS
                .iter()
                .filter(|row| row.library == library)
                .filter_map(|row| {
                    Some(StubEntry {
                        name: row.name.to_owned(),
                        version: Some(row.version(arch)?.to_owned()),
                        object_size: row.object_size,
                    })
                })
                .chain(
                    foreign
                        .iter()
                        .filter(|(lib, _)| *lib == library)
                        .map(|(_, entry)| entry.clone()),
                )
                .collect();
            (!entries.is_empty()).then(|| {
                (
                    library.soname(arch),
                    stubs::stub_library(library, arch, &entries),
                )
            })
        })
        .collect()
}

/// The names that `objects` import and that neither they, the runtime,
/// the stubs' table, the start code nor the linker define: the foreign
/// symbols that a package's `@external`s name in the C library (D-2756).
/// Each comes at the version that [`glibc::names`] lists for `arch`, the
/// same on every host (D-3185). A link for the host may also bind a name of
/// its glibc that the list lacks, at its default version there. Any other
/// name is left to `lld`'s error.
///
/// # Errors
///
/// [`LinkError::Object`] when an object cannot be read.
pub fn foreign_symbols(
    arch: Arch,
    objects: &[(String, Vec<u8>)],
) -> Result<Vec<(Library, StubEntry)>, LinkError> {
    use object::{Object as _, ObjectSymbol as _};
    let mut defined = BTreeSet::new();
    let mut imported = BTreeSet::new();
    for (module, bytes) in objects {
        let file = object::File::parse(bytes.as_slice())
            .map_err(|e| LinkError::Object(format!("`{module}`: {e}")))?;
        for symbol in file.symbols() {
            let Ok(name) = symbol.name() else {
                continue;
            };
            if symbol.is_undefined() {
                imported.insert(name.to_owned());
            } else if symbol.is_global() {
                defined.insert(name.to_owned());
            }
        }
    }
    let runtime: BTreeSet<&str> = cheby_runtime::symbols()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let foreign = imported.iter().filter(|name| {
        let name = name.as_str();
        !name.is_empty()
            && !defined.contains(name)
            && !runtime.contains(name)
            && glibc::stub_symbol(name).is_none()
            && !crt::DEFINES.contains(&name)
            && !glibc::LINKER_DEFINED.contains(&name)
    });
    Ok(foreign
        .filter_map(|name| foreign_symbol(name, arch))
        .collect())
}

/// How glibc defines `name` for `arch` ([`foreign_symbols`]).
fn foreign_symbol(name: &str, arch: Arch) -> Option<(Library, StubEntry)> {
    let entry = |version, object_size| StubEntry {
        name: name.to_owned(),
        version,
        object_size,
    };
    if let Some((library, version)) = glibc::names::function(name, arch) {
        return Some((library, entry(Some(version), None)));
    }
    if Arch::host() != Some(arch) {
        return None;
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(found) = glibc::host::foreign(name) {
        return Some((found.library, entry(found.version, found.object_size)));
    }
    None
}

/// The file name of the object of `module` in the temporary directory, which
/// no build path enters. A git package's module path holds its URL (D-1881),
/// which has no `%`. On Windows, where `cheby` may link for another platform,
/// a file name has no `:` and does not start with a device's, such as
/// `aux.o`.
pub(crate) fn object_file(module: &str) -> String {
    format!("m.{}.o", module.replace(':', "%%").replace('/', "%s"))
}

/// The file name of the package's C object at `index` of `sources` in the
/// temporary directory (D-1198).
pub(crate) fn native_object_file(index: usize) -> String {
    format!("native-{index}.o")
}

/// Links `job` into `job.output` for the host (module documentation).
///
/// # Errors
///
/// As [`link_with`], and [`LinkError::NoExecutables`] on a host that has no
/// line.
pub fn link(job: &LinkJob<'_>) -> Result<(), LinkError> {
    link_with(job, LldLine::host().ok_or(LinkError::NoExecutables)?)
}

/// Links `job` into `job.output` on `line` (module documentation), which
/// need not be the host's (D-2491).
///
/// # Errors
///
/// [`LinkError::NoLld`] when the linker cannot be started,
/// [`LinkError::LldFailed`] with its output when it fails,
/// [`LinkError::NoHostLibs`] when the link has C code and the C compiler
/// does not say where its libraries are, [`LinkError::BadArchive`] when the
/// archive of a link for macOS cannot be read, and [`LinkError::Io`] when a
/// directory or file cannot be written or the output cannot be renamed into
/// place.
pub fn link_with(job: &LinkJob<'_>, line: LldLine) -> Result<(), LinkError> {
    let io = |what: &str, path: &Path, e: std::io::Error| {
        LinkError::Io(format!("cannot {what} `{}`: {e}", path.display()))
    };
    let out_dir = job
        .output
        .parent()
        .ok_or_else(|| LinkError::Io(format!("`{}` has no directory", job.output.display())))?;
    let name = job
        .output
        .file_name()
        .ok_or_else(|| LinkError::Io(format!("`{}` has no file name", job.output.display())))?;
    let host = needs_host_libs(job, line)
        .then(HostLibs::find)
        .transpose()
        .map_err(LinkError::NoHostLibs)?;
    let tmp = std::env::temp_dir();
    sweep_dead(&tmp, OBJECTS_PREFIX);
    let objects = PrivateDir::create(&tmp, OBJECTS_PREFIX)?;
    let mut names = write_objects(job, line, &objects.path)?;
    let formatters = write_formatters(job, line, &objects.path)?;
    names.extend(formatters.clone());
    if let LldLine::Elf(arch) = line {
        let start = if host.is_some() {
            crt::Start::HostLibs
        } else {
            crt::Start::Stubs
        };
        let path = objects.path.join(crt::OBJECT_NAME);
        std::fs::write(&path, crt::start_object(arch, start)?)
            .map_err(|e| io("write", &path, e))?;
    }
    let stubs = match (line, &host) {
        (LldLine::Elf(arch), None) => stub_libraries(arch, &foreign_symbols(arch, job.objects)?)
            .into_iter()
            .map(|(soname, bytes)| (soname.to_owned(), bytes))
            .collect(),
        (LldLine::MachO, None) => {
            let archive = std::fs::read(job.archive).map_err(|e| LinkError::BadArchive {
                path: job.archive.to_owned(),
                message: e.to_string(),
            })?;
            macho::stubs(&macho::imports(job.objects, job.archive, &archive)?)
                .into_iter()
                .map(|(file, text)| (file.to_owned(), text.into_bytes()))
                .collect()
        }
        (LldLine::Elf(_) | LldLine::MachO, Some(_)) | (LldLine::Coff, _) => Vec::new(),
    };
    let stubs = write_stubs(&objects.path, &stubs)?;
    sweep_dead(out_dir, STAGING_PREFIX);
    let staging = PrivateDir::create(out_dir, STAGING_PREFIX)?;
    let staged = staging.path.join(name);
    let mut cmd = match line {
        LldLine::Elf(arch) => {
            let system = host
                .as_ref()
                .map_or_else(|| stub_args(&stubs), |host| host.elf_args(job.libraries));
            lld_command(arch, job, &objects.path, &staged, &names, &system)
        }
        LldLine::MachO => {
            let system = host.as_ref().map_or_else(
                || stubs.iter().map(OsString::from).collect(),
                |host| host.macho_args(job.libraries),
            );
            macho::lld_command(job, &objects.path, &staged, &names, &system)
        }
        LldLine::Coff => {
            let path = objects.path.join(windows::RESPONSE_FILE);
            std::fs::write(&path, windows::response(&names)).map_err(|e| io("write", &path, e))?;
            let mut inputs = pdb::Inputs::new(&objects.path)?;
            inputs.archive(job.archive)?;
            let native = windows::native_libraries(job).map_err(LinkError::Io)?;
            for library in native.iter().chain(job.system) {
                inputs.library(library)?;
            }
            let debug = job.debug.is_some();
            let formatters = formatters.is_some();
            windows::lld_command(
                job.lld,
                &objects.path,
                name,
                &inputs.names,
                debug,
                formatters,
            )
        }
    };
    let output = cmd.output().map_err(|e| LinkError::NoLld {
        lld: job.lld.to_owned(),
        message: e.to_string(),
    })?;
    if !output.status.success() {
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        return Err(LinkError::LldFailed {
            status: output.status.to_string(),
            output: text,
        });
    }
    finish(job, &staged, &objects.path, line)
}

/// Writes `stubs`, each its file's name and bytes, into [`STUBS_DIR`] under
/// `objects`, and returns their paths relative to `objects`.
fn write_stubs(objects: &Path, stubs: &[(String, Vec<u8>)]) -> Result<Vec<String>, LinkError> {
    if stubs.is_empty() {
        return Ok(Vec::new());
    }
    let io = |what: &str, path: &Path, e: std::io::Error| {
        LinkError::Io(format!("cannot {what} `{}`: {e}", path.display()))
    };
    let dir = objects.join(STUBS_DIR);
    std::fs::create_dir(&dir).map_err(|e| io("create", &dir, e))?;
    let mut files = Vec::with_capacity(stubs.len());
    for (file, bytes) in stubs {
        let path = dir.join(file);
        std::fs::write(&path, bytes).map_err(|e| io("write", &path, e))?;
        files.push(format!("{STUBS_DIR}/{file}"));
    }
    Ok(files)
}

/// Writes `job`'s objects into the directory `objects` and returns their
/// files' names in the link's order: the module objects and the program
/// object, then the package's C objects.
fn write_objects(
    job: &LinkJob<'_>,
    line: LldLine,
    objects: &Path,
) -> Result<Vec<String>, LinkError> {
    let mut names = Vec::with_capacity(job.objects.len());
    let mut write = |file: String, bytes: &[u8]| {
        let path = objects.join(&file);
        std::fs::write(&path, bytes)
            .map_err(|e| LinkError::Io(format!("cannot write `{}`: {e}", path.display())))?;
        names.push(file);
        Ok::<(), LinkError>(())
    };
    for (index, (module, bytes)) in job.objects.iter().enumerate() {
        let file = if line == LldLine::Coff {
            windows::object_file(index, module)
        } else {
            object_file(module)
        };
        write(file, bytes)?;
    }
    // The package's C objects follow the program object, each under its
    // place in `sources`: no module path holds `-`, so no name collides
    // (D-1198).
    for (index, (_, bytes)) in job.c_objects.iter().enumerate() {
        write(native_object_file(index), bytes)?;
    }
    Ok(names)
}

/// Writes what brings the formatters of [`crate::debuggers`] into an
/// executable with full debug info for Linux or Windows (D-3220) into the
/// directory `objects`, and gives the file name of the object that the link
/// takes for it. One for macOS has them in its `.dSYM`.
fn write_formatters(
    job: &LinkJob<'_>,
    line: LldLine,
    objects: &Path,
) -> Result<Option<String>, LinkError> {
    if job.debug.is_none_or(|debug| debug.level != DebugInfo::Full) {
        return Ok(None);
    }
    let write = |file: &str, bytes: &[u8]| {
        let path = objects.join(file);
        std::fs::write(&path, bytes)
            .map_err(|e| LinkError::Io(format!("cannot write `{}`: {e}", path.display())))
    };
    let object = match line {
        LldLine::Elf(arch) => debuggers::gdb_object(arch)?,
        LldLine::MachO => return Ok(None),
        LldLine::Coff => {
            write(debuggers::NATVIS_FILE, debuggers::NATVIS.as_bytes())?;
            let first = job.objects.first().map_or(&[][..], |(_, bytes)| bytes);
            debuggers::windows_object(first)?
        }
    };
    write(debuggers::OBJECT_NAME, &object)?;
    Ok(Some(debuggers::OBJECT_NAME.to_owned()))
}

/// Moves the linked executable `staged` to the output of `job`, with its
/// `.dSYM` when the link is for macOS and the job has the records for one
/// (D-2920, D-2921), or its PDB when the link is for Windows (D-3211). The
/// linker's map file is in the directory `objects`.
fn finish(
    job: &LinkJob<'_>,
    staged: &Path,
    objects: &Path,
    line: LldLine,
) -> Result<(), LinkError> {
    if let Some(debug) = job.debug.filter(|_| line == LldLine::MachO) {
        let bundle = dsym::write(staged, &objects.join(MAP_FILE), debug, object_file)?;
        return dsym::install(staged, &bundle, job.output);
    }
    if line == LldLine::Coff {
        // D-3213: the linker wrote both into the objects' directory, which
        // may be on another file system.
        let copy = |to: &Path| {
            let from = objects.join(to.file_name().unwrap_or_default());
            std::fs::copy(&from, to)
                .map(|_| ())
                .map_err(|e| LinkError::Io(format!("cannot write `{}`: {e}", to.display())))
        };
        copy(staged)?;
        if job.debug.is_some() {
            let name = pdb::file_name(staged.file_name().unwrap_or_default());
            let companion = staged.with_file_name(name);
            copy(&companion)?;
            return dsym::install(staged, &companion, job.output);
        }
    }
    std::fs::rename(staged, job.output)
        .map_err(|e| LinkError::Io(format!("cannot write `{}`: {e}", job.output.display())))
}

/// A fresh directory only its owner can read, removed with everything in
/// it when dropped.
pub(crate) struct PrivateDir {
    path: PathBuf,
}

impl PrivateDir {
    /// The directory.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Creates `<parent>/<prefix>-<pid>-<n>` for the first `n` whose
    /// directory does not exist yet.
    pub(crate) fn create(parent: &Path, prefix: &str) -> Result<Self, LinkError> {
        let pid = std::process::id();
        for n in 0_u32..10_000 {
            let mut name = OsString::from(prefix);
            name.push(format!("-{pid}-{n}"));
            let path = parent.join(name);
            match create_private(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(LinkError::Io(format!(
                        "cannot create `{}`: {e}",
                        path.display()
                    )));
                }
            }
        }
        Err(LinkError::Io(format!(
            "cannot create a fresh directory in `{}`",
            parent.display()
        )))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        // Nothing to report if it fails: the directory is the command's own.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// D-1112, on D-1127's model: deletes every `<prefix>-<pid>-<n>`
/// directory directly under `parent` that the effective user owns and
/// whose process is dead, ignoring every failure (module documentation).
pub fn sweep_dead(parent: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let own = std::process::id();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| leftover_pid(name, prefix))
        else {
            continue;
        };
        if pid == own {
            continue;
        }
        let path = entry.path();
        if !is_own_directory(&path) || process_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_dir_all(&path);
    }
}

/// The process id in a link directory's name `<prefix>-<pid>-<n>`, two
/// non-empty runs of ASCII digits, or `None` for any other name.
fn leftover_pid(name: &str, prefix: &str) -> Option<u32> {
    let (pid, n) = name
        .strip_prefix(prefix)?
        .strip_prefix('-')?
        .split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(pid) && digits(n) {
        pid.parse().ok()
    } else {
        None
    }
}

/// Refuses a link whose records were compiled in different profiles:
/// `records` pairs each record with the module path of its object, and
/// the first record's profile is the link's. A release record calls its
/// callees' masked symbols, which no debug record defines, so a mixed link
/// would fail late or, for an all-owned callee, call code of the other
/// profile.
///
/// # Errors
///
/// [`LinkError::Profiles`] naming the first record of another profile.
pub fn check_profiles(records: &[(&str, &CodeRecord)]) -> Result<(), LinkError> {
    let Some(&(_, first)) = records.first() else {
        return Ok(());
    };
    match records.iter().find(|(_, r)| r.profile != first.profile) {
        Some((module, record)) => Err(LinkError::Profiles(format!(
            "a link of {} code holds a {} record of `{module}`",
            first.profile.name(),
            record.profile.name()
        ))),
        None => Ok(()),
    }
}

/// D-918's check over the copies of a link: every name that several
/// records define `Local` has the same kind, contents, alignment and
/// relocations (by target name) in each. `records` pairs each record with
/// the module path of its object. Objects are replays of the records
/// (D-915), so equal records give equal copies.
///
/// # Errors
///
/// [`LinkError::Copies`] naming the first symbol whose copies differ.
pub fn check_copies(records: &[(&str, &CodeRecord)]) -> Result<(), LinkError> {
    let mut seen: BTreeMap<&str, (&str, Copy<'_>)> = BTreeMap::new();
    for &(module, record) in records {
        for (index, symbol) in (0_u32..).zip(&record.symbols) {
            if symbol.linkage != SymbolLinkage::Local {
                continue;
            }
            let copy = Copy::of(record, index);
            match seen.get(symbol.name.as_str()) {
                Some((first, theirs)) if *theirs != copy => {
                    return Err(LinkError::Copies(format!(
                        "the local copies of `{}` in `{first}` and `{module}` differ (D-918)",
                        symbol.name
                    )));
                }
                Some(_) => {}
                None => {
                    seen.insert(&symbol.name, (module, copy));
                }
            }
        }
    }
    Ok(())
}

/// What a local definition's copies must agree on.
#[derive(PartialEq, Eq)]
struct Copy<'a> {
    kind: cheby_codegen_clif::record::SymbolKind,
    align: Option<u64>,
    bytes: Option<&'a [u8]>,
    zeros: Option<u64>,
    /// `(offset, kind, target name, addend)`; the kind is `None` for data.
    relocs: Vec<(u32, Option<String>, Option<&'a str>, i64)>,
}

impl<'a> Copy<'a> {
    fn of(record: &'a CodeRecord, index: u32) -> Self {
        let name = |symbol: u32| record.symbol_at(symbol).map(|s| s.name.as_str());
        let kind = record
            .symbol_at(index)
            .map_or(cheby_codegen_clif::record::SymbolKind::Function, |s| s.kind);
        if let Some(function) = record.functions.iter().find(|f| f.symbol == index) {
            return Self {
                kind,
                align: Some(function.align),
                bytes: Some(&function.bytes),
                zeros: None,
                relocs: function
                    .relocs
                    .iter()
                    .map(|r| {
                        (
                            r.offset,
                            Some(format!("{:?}", r.kind)),
                            name(r.symbol),
                            r.addend,
                        )
                    })
                    .collect(),
            };
        }
        if let Some(data) = record.data.iter().find(|d| d.symbol == index) {
            let (bytes, zeros) = match &data.contents {
                RecordContents::Bytes(bytes) => (Some(bytes.as_slice()), None),
                RecordContents::Zeros(size) => (None, Some(*size)),
            };
            return Self {
                kind,
                align: data.align,
                bytes,
                zeros,
                relocs: data
                    .relocs
                    .iter()
                    .map(|r| (r.offset, None, name(r.symbol), r.addend))
                    .collect(),
            };
        }
        Self {
            kind,
            align: None,
            bytes: None,
            zeros: None,
            relocs: Vec::new(),
        }
    }
}
