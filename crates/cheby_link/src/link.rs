//! The link (D-933, D-934, D-936): the module objects, the program object
//! and the runtime archive become an executable for the host, linked by
//! `lld` alone or by `cc` from `PATH` ([`without_cc`], D-2759, D-2796).
//!
//! `lld` alone on macOS on arm64, with an `lld` and no `[native]` code
//! (D-2792 to D-2796): the objects' directory also gets
//! `stubs/libSystem.tbd`, and `stubs/libiconv.tbd` when the link imports
//! a name of libiconv, the text stubs that [`crate::macho`] writes from
//! the names the objects and the archive import, and `ld64.lld` runs
//! there on [`crate::macho::lld_flags`]'s line, with the objects, the
//! archive and the stubs. It writes the ad-hoc signature and `LC_UUID`
//! itself. [`link_with`] takes the line as an argument, so a link for
//! macOS runs on any host with an `lld`.
//!
//! Every link for macOS, with `lld` alone or through `cc`, also makes the
//! linker write its map file into the objects' directory, and writes the
//! `.dSYM` of the executable from it and from the link's code records
//! ([`LinkJob::debug`], [`crate::dsym`], D-2920 to D-2925). The two are
//! staged and moved into place together (D-2921).
//!
//! `lld` alone, on Linux with an `lld` and no `[native]` code (D-2754):
//!
//! - The objects' directory also gets the start object `cb$crt.o`
//!   ([`crt::start_object`], D-2756) and `stubs/<soname>`, a stub of each
//!   of D-1113's libraries that the link needs, from the table of
//!   [`glibc`] and the names a package's `@external` adds
//!   ([`stubs::stub_library`], D-2755, D-2761). Weak names newer than
//!   glibc 2.28 stay null (D-2757).
//! - The line is [`lld_flags`]: D-1112's flags with what `cc` added
//!   itself, then `cb$crt.o`, the objects and the archive as on `cc`'s
//!   line, then `--as-needed` and the stubs in D-1113's order. `lld` runs
//!   in the objects' directory with relative names, with
//!   [`LLD_REMOVED_VARS`] removed, and writes into the staged output
//!   below, as `cc` does.
//!
//! `lld` alone on Windows, always: [`crate::windows`] has its line.
//!
//! `cc`, otherwise, with D-1112's line:
//!
//! D-1112:
//!
//! - `cc` is looked up in `PATH`, with `CC`, `LD`, `CFLAGS`, `LDFLAGS` and
//!   `MACOSX_DEPLOYMENT_TARGET` removed from its environment, so nothing
//!   but `PATH` reaches the link from the environment (D-264).
//! - Inputs, in this order: the module objects in build order, the program
//!   object, the package's C objects in `sources` order, the runtime
//!   archive, the package's `libraries` as `-l<name>` in manifest order,
//!   then the archive's system libraries ([`crate::native_libs`]): the
//!   package's native code comes where D-1112's line leaves room for it
//!   (D-940, D-1198).
//! - Flags: on Linux `-pie -Wl,--gc-sections -Wl,-z,start-stop-gc
//!   -Wl,--eh-frame-hdr -Wl,-z,relro,-z,now -Wl,--build-id=sha1`
//!   (`-z start-stop-gc` since D-1253, so the program object's
//!   `__start_`/`__stop_` references keep no record entries alive,
//!   `crate::gc`); on macOS `-arch arm64 -mmacosx-version-min=<the
//!   archive's minimum> -Wl,-dead_strip -Wl,-S` (the minimum is 13.3; no
//!   debug map) and `-Wl,-map,cb$map`, the map file (D-2922).
//! - The objects are written into a fresh private temporary directory,
//!   each named after its module path (`hello_world.o`, `std::io.o`; the
//!   program object `cb$program.o`), and `cc` runs in that directory with
//!   relative names, so no path of the build reaches the command line but
//!   the archive's and the output's.
//! - The linker writes into a fresh private directory created inside the
//!   output directory, under the output's final basename, since ld64
//!   derives `LC_UUID` and the signature's identifier from it (D-933,
//!   D-934); the file is then renamed into place, on one file system. Both
//!   directories are removed on every path that returns or unwinds; a
//!   signal that takes its default action (Ctrl-C, SIGTERM) during the
//!   link ends the process without removing them, as D-1127 says of
//!   temporary caches.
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
//! - A `cc` that cannot be started and a failed link are tool errors that
//!   show the linker's output, which is never parsed (D-933).
//! - A `--cfg cheby_sanitize` build adds its sanitizer's runtime to the
//!   line ([`sanitizer_args`], D-1337). Every other build adds nothing.
//! - With an `lld` ([`LinkJob::lld`], D-2601), the line also has
//!   `-B lld/`, and the objects' directory holds symbolic links to that
//!   `lld` under the names `cc` looks for there first, so `cc` runs it
//!   whatever its file is named, and the line holds no path of the cache
//!   (D-2602). On Linux they are `lld/ld`, the linker GCC and Clang run by
//!   default, and `lld/ld.lld`, Clang's when it is built to default to
//!   lld; GCC 8, RHEL 8's, has no `-fuse-ld=lld`, and GCC has no
//!   `--ld-path`. On macOS lld run as `ld` would take the ELF driver, so
//!   the line adds `-fuse-ld=lld` and the link is `lld/ld64.lld`. Without
//!   an `lld`, `cc` links with its own linker until the lane's later
//!   packages delete this line (D-2474).
//!
//! [`check_copies`] is D-918's check over the copies of a link, which
//! `cheby build` runs in debug toolchains before linking.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use cheby_codegen_clif::record::{CodeRecord, RecordContents, SymbolLinkage};

use crate::dsym::{self, DebugRecords, MAP_FILE};
use crate::glibc::{self, Arch, Library};
use crate::linker::Flavor;
use crate::stubs::{self, StubEntry};
use crate::{LinkError, crt, macho, native_libs, windows};

/// The environment variables removed from `cc`'s environment (D-933).
pub const REMOVED_VARS: [&str; 5] = ["CC", "LD", "CFLAGS", "LDFLAGS", "MACOSX_DEPLOYMENT_TARGET"];

/// The C compiler that links, looked up in `PATH` (D-933).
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
    /// The package's `libraries`, as `-l<name>` before the archive's
    /// system libraries (D-940, D-1198).
    pub libraries: &'a [String],
    /// The runtime archive, checked with
    /// [`crate::archive::check_runtime_id`] by the caller.
    pub archive: &'a Path,
    /// The libraries of Microsoft that a link for Windows takes, each by
    /// its path, in their order (D-3130); empty for every other link.
    pub system: &'a [PathBuf],
    /// The executable to write: an absolute path whose directory exists.
    pub output: &'a Path,
    /// The `lld` that `cc` links with, of any file name, or `None` for
    /// `cc`'s own linker (D-2601, D-2602).
    pub lld: Option<&'a Path>,
    /// What the `.dSYM` of an executable for macOS is written from
    /// (D-2920), or `None` for a link that writes none. A link for Linux
    /// writes none either way: its executable carries the objects' DWARF.
    pub debug: Option<DebugRecords<'a>>,
}

/// The directory in the objects' directory that holds the link to
/// [`LinkJob::lld`] under its flavor's name (D-2602).
pub const LLD_DIR: &str = "lld";

/// What the link line for `host` takes to link with `lld` (D-2602):
/// `cc` looks for its linker in the `-B` directory first, which [`link`]
/// fills with [`lld_names`].
#[must_use]
pub fn lld_args(host: LinkHost) -> Vec<String> {
    let mut args = vec![format!("-B{LLD_DIR}/")];
    if host == LinkHost::MacOs {
        args.push("-fuse-ld=lld".to_owned());
    }
    args
}

/// The names under which [`link`] links `lld` into the `-B` directory
/// for `host` (D-2602): lld reads its driver from the name.
#[must_use]
pub const fn lld_names(host: LinkHost) -> &'static [&'static str] {
    match host {
        LinkHost::Linux => &["ld", "ld.lld"],
        LinkHost::MacOs => &["ld64.lld"],
    }
}

/// The kind of host a link line is for (module documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkHost {
    /// macOS: ld64 through `cc`.
    MacOs,
    /// Linux: GNU ld (or lld) through `cc`.
    Linux,
}

impl LinkHost {
    /// The host this `cheby` links for.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// The flags of the link line for the host, before the output and the
/// inputs (module documentation).
#[must_use]
pub fn flags() -> Vec<String> {
    flags_for(LinkHost::current())
}

/// The flags of the link line for `host` (module documentation). On Linux,
/// `-z start-stop-gc` keeps the program object's `__start_`/`__stop_`
/// references from keeping the record entries' sections, and so every
/// function, alive (D-1253; GNU ld 2.37, lld 13).
#[must_use]
pub fn flags_for(host: LinkHost) -> Vec<String> {
    match host {
        LinkHost::MacOs => {
            let arch = if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                std::env::consts::ARCH
            };
            let mut flags = vec!["-arch".to_owned(), arch.to_owned()];
            if let Some(min) = native_libs::macos_min_version() {
                flags.push(format!("-mmacosx-version-min={min}"));
            }
            flags.extend(["-Wl,-dead_strip", "-Wl,-S"].map(str::to_owned));
            flags
        }
        LinkHost::Linux => [
            "-pie",
            "-Wl,--gc-sections",
            START_STOP_GC,
            "-Wl,--eh-frame-hdr",
            "-Wl,-z,relro,-z,now",
            "-Wl,--build-id=sha1",
        ]
        .map(str::to_owned)
        .to_vec(),
    }
}

/// D-1253's flag on D-1112's Linux link line. It applies to the whole
/// line, so the package's own C objects (`[native]` sources) and the
/// archive's members link under it too: a C section registry read only
/// through `__start_`/`__stop_` (entries marked `used` but not `retain`)
/// may be dropped by `--gc-sections` under `cheby build` on Linux, where
/// GNU ld's default would keep it, while `cheby run`'s shared library (no
/// GC, `crate::shlib`) keeps it (the review's SOUND-1). GNU ld 2.40 keeps
/// it anyway when more than one relocation names `__start_`, as aarch64's
/// default GOT access does (D-1306). D-1288: the flag stays on the whole
/// line, and package C code marks such entries `__attribute__((retain))`
/// (§12.5.4).
pub const START_STOP_GC: &str = "-Wl,-z,start-stop-gc";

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
pub fn sanitizer_args(host: LinkHost, runtime: Option<&str>) -> Vec<String> {
    let Some(runtime) = runtime else {
        return Vec::new();
    };
    match host {
        LinkHost::Linux => vec![
            "-Wl,--whole-archive".to_owned(),
            runtime.to_owned(),
            "-Wl,--no-whole-archive".to_owned(),
        ],
        LinkHost::MacOs => {
            let dir = Path::new(runtime)
                .parent()
                .map_or_else(String::new, |dir| dir.display().to_string());
            vec![runtime.to_owned(), format!("-Wl,-rpath,{dir}")]
        }
    }
}

/// The line of a link that `lld` makes alone, with no `cc` (D-2759,
/// D-2796).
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

/// The line of a link that `lld` makes alone, with no `cc` (D-2759,
/// D-2796): an `lld` was found, the host has a line ([`LldLine::host`]),
/// and the link has no `[native]` code and no sanitizer's runtime, which
/// still link through `cc` until the lane's later packages (D-2474,
/// D-2477). `None` for a link through `cc`, which Windows never has.
#[must_use]
pub fn without_cc(job: &LinkJob<'_>) -> Option<LldLine> {
    job.lld?;
    let line = LldLine::host()?;
    if line == LldLine::Coff {
        return Some(line);
    }
    (job.c_objects.is_empty() && job.libraries.is_empty() && SANITIZER_RUNTIME.is_none())
        .then_some(line)
}

/// The directory in the objects' directory that holds the stub libraries
/// of a link without `cc` (D-2755).
pub const STUBS_DIR: &str = "stubs";

/// The variables removed from `lld`'s environment: each would change
/// what it writes or where (D-264).
pub const LLD_REMOVED_VARS: [&str; 3] = ["LLD_REPRODUCE", "LLD_IN_TEST", "LLD_VERSION"];

/// The flags of D-2754's line for `arch`, before the output and the
/// inputs: D-1112's Linux flags, which `cc` passed with `-Wl,`, and what
/// `cc` added itself, the emulation, the dynamic loader and the hash
/// table's style.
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
/// order) with `job`'s archive into `staged` with `lld` alone, for
/// `arch` (D-2754): the start object first, then the objects, the
/// archive, and `stubs`, the stub libraries' files in [`STUBS_DIR`], in
/// [`Library::ALL`]'s order, each needed only if the link uses it.
#[must_use]
pub fn lld_command(
    arch: Arch,
    lld: &Path,
    job: &LinkJob<'_>,
    objects: &Path,
    staged: &Path,
    names: &[String],
    stubs: &[String],
) -> Command {
    let mut cmd = crate::linker::command(lld, Flavor::Elf);
    for var in LLD_REMOVED_VARS {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .args(lld_flags(arch))
        .arg("-o")
        .arg(staged)
        .arg(crt::OBJECT_NAME)
        .args(names)
        .arg(job.archive)
        .arg("--as-needed")
        .args(stubs);
    cmd
}

/// The stub libraries of a link without `cc` for `arch`, each with its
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
/// Each comes as the host's glibc defines it, at its default version
/// there, so the executable needs that version as a link with `cc`
/// would; a name the host does not define is left to `lld`'s error.
///
/// # Errors
///
/// [`LinkError::Object`] when an object cannot be read.
pub fn foreign_symbols(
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
    Ok(host_definitions(foreign))
}

/// How the host's glibc defines `names` (D-2756).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn host_definitions<'a>(names: impl Iterator<Item = &'a String>) -> Vec<(Library, StubEntry)> {
    names
        .filter_map(|name| {
            let found = glibc::host::foreign(name)?;
            Some((
                found.library,
                StubEntry {
                    name: name.clone(),
                    version: found.version,
                    object_size: found.object_size,
                },
            ))
        })
        .collect()
}

/// No host's glibc to read: links without `cc` are Linux's (D-2759).
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn host_definitions<'a>(names: impl Iterator<Item = &'a String>) -> Vec<(Library, StubEntry)> {
    let _ = names.count();
    Vec::new()
}

/// The command that links `names` (the objects' files in `objects`, in
/// order) with `job`'s archive and libraries into `staged`, for `host`
/// (module documentation): what [`link`] runs.
#[must_use]
pub fn command(
    host: LinkHost,
    job: &LinkJob<'_>,
    objects: &Path,
    staged: &Path,
    names: &[String],
) -> Command {
    let mut cmd = Command::new(CC);
    for var in REMOVED_VARS {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .args(flags_for(host))
        .args(job.lld.map(|_| lld_args(host)).into_iter().flatten())
        .args(sanitizer_args(host, SANITIZER_RUNTIME))
        .args((host == LinkHost::MacOs).then(|| format!("-Wl,-map,{MAP_FILE}")))
        .arg("-o")
        .arg(staged)
        .args(names)
        .arg(job.archive)
        .args(job.libraries.iter().map(|name| format!("-l{name}")))
        .args(native_libs::link_args());
    cmd
}

/// The file name of an object in the temporary directory: its module
/// path's, which no build path enters.
fn object_file(module: &str) -> String {
    // A git package's module path holds its URL (D-1881). No URL holds `%`.
    format!("{}.o", module.replace('/', "%"))
}

/// The file name of the package's C object at `index` of `sources` in the
/// temporary directory (D-1198).
pub(crate) fn native_object_file(index: usize) -> String {
    format!("native-{index}.o")
}

/// Links `job` into `job.output` (module documentation): with `lld`
/// alone on the line [`without_cc`] chooses, else with `cc`.
///
/// # Errors
///
/// As [`link_with`], and [`LinkError::NoLinker`] on Windows without an
/// `lld`.
pub fn link(job: &LinkJob<'_>) -> Result<(), LinkError> {
    if cfg!(windows) && job.lld.is_none() {
        return Err(LinkError::NoLinker);
    }
    link_with(job, without_cc(job).zip(job.lld))
}

/// Links `job` into `job.output` with `alone`, `lld` alone on its line
/// with the `lld` at its path, or with `cc` for `None` (module
/// documentation). The line need not be the host's: a link for macOS
/// runs on any host that has an `lld` (D-2491).
///
/// # Errors
///
/// [`LinkError::NoCc`] or [`LinkError::NoLld`] when the linker cannot
/// be started, [`LinkError::LinkFailed`] or [`LinkError::LldFailed`]
/// with the linker's output when it fails, [`LinkError::BadArchive`] when
/// the archive of a link for macOS cannot be read, and [`LinkError::Io`]
/// when a directory or file cannot be written or the output cannot be
/// renamed into place.
pub fn link_with(job: &LinkJob<'_>, alone: Option<(LldLine, &Path)>) -> Result<(), LinkError> {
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
    let tmp = std::env::temp_dir();
    sweep_dead(&tmp, OBJECTS_PREFIX);
    let objects = PrivateDir::create(&tmp, OBJECTS_PREFIX)?;
    let names = write_objects(job, alone.map(|(line, _)| line), &objects.path)?;
    let mut stub_files = Vec::new();
    match alone {
        Some((LldLine::Elf(arch), _)) => {
            let path = objects.path.join(crt::OBJECT_NAME);
            std::fs::write(&path, crt::start_object(arch)?).map_err(|e| io("write", &path, e))?;
            let dir = objects.path.join(STUBS_DIR);
            std::fs::create_dir(&dir).map_err(|e| io("create", &dir, e))?;
            for (soname, bytes) in stub_libraries(arch, &foreign_symbols(job.objects)?) {
                let path = dir.join(soname);
                std::fs::write(&path, bytes).map_err(|e| io("write", &path, e))?;
                stub_files.push(format!("{STUBS_DIR}/{soname}"));
            }
        }
        Some((LldLine::MachO, _)) => {
            let archive = std::fs::read(job.archive).map_err(|e| LinkError::BadArchive {
                path: job.archive.to_owned(),
                message: e.to_string(),
            })?;
            let imports = macho::imports(job.objects, job.archive, &archive)?;
            let dir = objects.path.join(STUBS_DIR);
            std::fs::create_dir(&dir).map_err(|e| io("create", &dir, e))?;
            for (file, text) in macho::stubs(&imports) {
                let path = dir.join(file);
                std::fs::write(&path, text).map_err(|e| io("write", &path, e))?;
                stub_files.push(format!("{STUBS_DIR}/{file}"));
            }
        }
        Some((LldLine::Coff, _)) => {
            let path = objects.path.join(windows::RESPONSE_FILE);
            std::fs::write(&path, windows::response(&names)).map_err(|e| io("write", &path, e))?;
        }
        None => {
            if let Some(lld) = job.lld {
                link_lld(&objects.path, lld)?;
            }
        }
    }
    sweep_dead(out_dir, STAGING_PREFIX);
    let staging = PrivateDir::create(out_dir, STAGING_PREFIX)?;
    let staged = staging.path.join(name);
    let failed = |output: &std::process::Output| {
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.to_string(), text)
    };
    if let Some((line, lld)) = alone {
        let mut cmd = match line {
            LldLine::Elf(arch) => {
                lld_command(arch, lld, job, &objects.path, &staged, &names, &stub_files)
            }
            LldLine::MachO => {
                macho::lld_command(lld, job, &objects.path, &staged, &names, &stub_files)
            }
            LldLine::Coff => {
                let native = windows::native_libraries(job).map_err(LinkError::Io)?;
                windows::lld_command(lld, job, &objects.path, &staged, &native)
            }
        };
        let output = cmd.output().map_err(|e| LinkError::NoLld {
            lld: lld.to_owned(),
            message: e.to_string(),
        })?;
        if !output.status.success() {
            let (status, output) = failed(&output);
            return Err(LinkError::LldFailed { status, output });
        }
    } else {
        let mut cmd = command(LinkHost::current(), job, &objects.path, &staged, &names);
        let output = cmd.output().map_err(|e| LinkError::NoCc(e.to_string()))?;
        if !output.status.success() {
            let (status, output) = failed(&output);
            return Err(LinkError::LinkFailed { status, output });
        }
    }
    finish(job, &staged, &objects.path, alone.map(|(line, _)| line))
}

/// Writes `job`'s objects into the directory `objects` and returns their
/// files' names in the link's order: the module objects and the program
/// object, then the package's C objects.
fn write_objects(
    job: &LinkJob<'_>,
    line: Option<LldLine>,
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
        let file = if line == Some(LldLine::Coff) {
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

/// Moves the linked executable `staged` to the output of `job`, with its
/// `.dSYM` when the link is for macOS and the job has the records for one
/// (D-2920, D-2921). `line` is that of an `lld` alone, and without one `cc`
/// linked for the host. The linker's map file is in the directory `objects`.
fn finish(
    job: &LinkJob<'_>,
    staged: &Path,
    objects: &Path,
    line: Option<LldLine>,
) -> Result<(), LinkError> {
    let macos = match line {
        Some(line) => line == LldLine::MachO,
        None => LinkHost::current() == LinkHost::MacOs,
    };
    if let Some(debug) = job.debug.filter(|_| macos) {
        let bundle = dsym::write(staged, &objects.join(MAP_FILE), debug, object_file)?;
        return dsym::install(staged, &bundle, job.output);
    }
    std::fs::rename(staged, job.output)
        .map_err(|e| LinkError::Io(format!("cannot write `{}`: {e}", job.output.display())))
}

/// Creates `<objects>/lld/` with symbolic links to `lld` under
/// [`lld_names`], which `-B lld/` makes `cc` run (D-2602). lld reads its
/// driver from the link's name, and the dynamic loader resolves `$ORIGIN`
/// through the link, so an `lld` beside its libraries, as rustup's
/// `rust-lld`, runs too.
fn link_lld(objects: &Path, lld: &Path) -> Result<(), LinkError> {
    let dir = objects.join(LLD_DIR);
    std::fs::create_dir(&dir)
        .map_err(|e| LinkError::Io(format!("cannot create `{}`: {e}", dir.display())))?;
    for name in lld_names(LinkHost::current()) {
        let program = dir.join(name);
        symlink(lld, &program).map_err(|e| {
            LinkError::Io(format!(
                "cannot link `{}` to `{}`: {e}",
                program.display(),
                lld.display()
            ))
        })?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Windows links no executable through `cc` (D-3163).
#[cfg(not(unix))]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::fs::copy(target, link).map(|_| ())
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

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(windows)]
fn create_private(path: &Path) -> std::io::Result<()> {
    crate::access::create_private(path)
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

#[cfg(windows)]
use crate::access::is_own_directory;
#[cfg(windows)]
pub use crate::access::process_alive;

/// Whether `path` is a directory of the effective user. `symlink_metadata`
/// never follows a symbolic link, so a link is not a directory here and is
/// never deleted.
#[cfg(unix)]
fn is_own_directory(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: `geteuid` takes no arguments, cannot fail and touches no
    // memory of ours.
    let euid = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == euid)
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

/// Whether the process `pid` exists: `kill(pid, 0)` succeeds or fails
/// with anything but `ESRCH`, such as `EPERM` for another user's process.
/// A pid that `pid_t` cannot hold, or 0, counts as alive, so it is never
/// swept.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    if pid <= 0 {
        return true;
    }
    // SAFETY: signal 0 sends nothing: `kill` only checks that the process
    // exists and may be signalled, and touches no memory of ours. `pid` is
    // positive, so it names one process, never a process group.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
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
