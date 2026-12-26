//! AOT object output and linking (D-915, D-933): what `cheby build` does
//! after code generation.
//!
//! - Each module's code record (`cheby_codegen_clif::record`, D-914) is
//!   replayed into one relocatable object ([`object::replay`]): ELF for
//!   Linux targets, Mach-O for macOS, COFF for Windows (`coff.rs`,
//!   D-3160). Replay is serialization, never a
//!   second code generation, so an executable runs the bytes `cheby run`
//!   runs (ADR-0047). A record with source positions also gets DWARF line
//!   tables (`dwarf.rs`, D-938), which Linux executables keep and macOS
//!   ones leave out (`-S`).
//! - The program object ([`program::program_object`]) holds the entries
//!   unit, the program image `cb$image`, the C `main` and the import of
//!   the runtime ID's symbol (D-915, D-925, D-930).
//! - The runtime archive `libcheby_rt_exe.a` is found next to the running
//!   `cheby` or through `CHEBY_RT_ARCHIVE`, and must define this
//!   compiler's runtime ID ([`archive`], D-929, D-930): `cheby build`
//!   needs it, so `cargo build -p cheby_rt_exe` comes first.
//! - [`link::link`] links with `lld` alone (D-2474), with the fixed flags
//!   and input order of D-933 and D-1112, so no C compiler and no Xcode
//!   tools are needed: on Linux with the start object of [`crt`] and the
//!   stub libraries that [`stubs`] writes from [`glibc`]'s table (D-2754 to
//!   D-2758), on macOS with the text stubs that [`macho`] writes from the
//!   link's own imports (D-2792 to D-2795), on Windows with Microsoft's
//!   libraries ([`windows`], D-3163). A link with C code takes the system's
//!   own libraries, where the host's C compiler says they are
//!   ([`host_libs`], D-3181). [`native_libs`] holds the archive's system
//!   libraries and the build resolver of E0053 (D-943).
//! - [`dsym`] writes the `.dSYM` beside a macOS executable, with one DWARF
//!   for the program at the addresses of the linker's map file (D-2482,
//!   D-2920 to D-2926).
//! - [`debuggers`] holds the formatters that show a program's values in GDB,
//!   LLDB and Windows's debuggers, and puts them where each finds them
//!   (D-2481, D-3220).
//! - [`linker`] finds `lld`: the one `CHEBY_LLD` names, the one embedded
//!   in `cheby` with the feature `bundled-linker`, the one of the Rust
//!   toolchain that built `cheby` without it, or one in `PATH` (D-2472,
//!   D-2601, D-3180).
//! - A package's `[native]` code (D-940): [`cc`] compiles each C source
//!   with D-942's fixed flags and reports the files it read, with
//!   `cheby.h` embedded ([`cc::HEADER`], D-945); [`shlib`] links the
//!   package's shared library with its forwarder for the commands that run
//!   code in the `cheby` process (D-941) and reads the names a C object
//!   defines (D-944). The same C objects go into executables
//!   ([`link::LinkJob::c_objects`]).
//!
//! See `docs/plan/architecture.md`.

use std::fmt;
use std::path::PathBuf;

use cheby_codegen_clif::record::RecordError;

#[cfg(windows)]
mod access;
pub mod archive;
pub mod cc;
mod codeview;
#[cfg(test)]
mod codeview_tests;
mod coff;
#[cfg(test)]
mod coff_tests;
pub mod crt;
pub mod debuggers;
pub mod dsym;
#[cfg(test)]
mod dsym_tests;
mod dwarf;
#[cfg(test)]
mod dwarf_full_tests;
#[cfg(test)]
mod dwarf_tests;
pub mod gc;
pub mod glibc;
#[cfg(test)]
mod glibc_tests;
pub mod host_libs;
#[cfg(test)]
mod host_libs_tests;
pub mod link;
mod link_map;
pub mod linker;
#[cfg(test)]
mod linker_tests;
pub mod macho;
#[cfg(test)]
mod macho_tests;
pub mod msvc;
#[cfg(test)]
mod msvc_tests;
pub mod native_libs;
pub mod object;
pub mod own_dir;
pub mod pdb;
#[cfg(test)]
mod pdb_tests;
pub mod program;
pub mod shlib;
pub mod strip;
pub mod stubs;
pub mod windows;
#[cfg(test)]
mod windows_tests;

#[cfg(test)]
mod cc_tests;
#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod object_tests;
#[cfg(test)]
mod program_tests;

/// Why an object could not be written or a program could not be linked.
/// Every variant but [`LinkError::Record`], [`LinkError::Object`],
/// [`LinkError::Copies`] and [`LinkError::Profiles`] is a tool error of
/// `cheby build`, whose text is its `Display` (D-1114).
#[derive(Debug)]
pub enum LinkError {
    /// The code record is malformed or does not fit the target.
    Record(RecordError),
    /// `cranelift-object` or the `object` crate refused the object.
    Object(String),
    /// D-918's check: two local copies of one name differ (an internal
    /// error).
    Copies(String),
    /// The records of one link were compiled in different profiles (an
    /// internal error, [`crate::link::check_profiles`]).
    Profiles(String),
    /// The runtime archive does not exist (D-929).
    MissingArchive(PathBuf),
    /// `CHEBY_RT_ARCHIVE` names a relative path (D-929).
    RelativeArchiveVar(PathBuf),
    /// There is no pack of the platform (D-3184).
    NoPack {
        platform: String,
        /// The archive's path in the directory of the packs.
        file: String,
        /// The directory, when `CHEBY_PACKS` names one.
        packs: Option<PathBuf>,
    },
    /// `CHEBY_PACKS` names a relative path (D-3184).
    RelativePacksVar(PathBuf),
    /// The runtime archive cannot be read as an archive.
    BadArchive { path: PathBuf, message: String },
    /// The runtime archive lacks this compiler's runtime ID (D-930).
    StaleArchive { path: PathBuf, symbol: String },
    /// `CHEBY_LLD` names a relative path (D-2601).
    RelativeLldVar(PathBuf),
    /// `CHEBY_LLD` names no file (D-2601).
    MissingLld(PathBuf),
    /// The `lld` embedded in `cheby` does not decompress to what its
    /// build recorded (D-2599).
    BadEmbeddedLld(String),
    /// This system has no line of `lld` (D-892).
    NoExecutables,
    /// The C compiler, whose libraries a link with C code takes, does not
    /// say where they are (D-3181).
    NoHostLibs(String),
    /// No `lld` was found, and nothing else links (D-2474).
    NoLinker,
    /// `lld` could not be started.
    NoLld { lld: PathBuf, message: String },
    /// The link failed: `lld`'s status and its output, unparsed (D-933).
    LldFailed { status: String, output: String },
    /// A temporary directory, an object file or the output could not be
    /// written.
    Io(String),
}

impl LinkError {
    /// Whether the error is about the build's setting, a tool error of
    /// `cheby build`, rather than an internal failure.
    #[must_use]
    pub const fn is_tool_error(&self) -> bool {
        !matches!(
            self,
            Self::Record(_) | Self::Object(_) | Self::Copies(_) | Self::Profiles(_)
        )
    }
}

/// The help that the archive's tool errors end with (D-929, D-930).
const BUILD_ARCHIVE: &str =
    "build it with `cargo build -p cheby_rt_exe`, with the profile of this `cheby`";

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Record(error) => write!(f, "{error}"),
            Self::Object(message) => write!(f, "writing an object failed: {message}"),
            Self::Copies(message) | Self::Profiles(message) | Self::Io(message) => {
                write!(f, "{message}")
            }
            Self::MissingArchive(path) => write!(
                f,
                "the runtime archive `{}` does not exist, and `cheby build` links it into every \
                 executable; {BUILD_ARCHIVE}",
                path.display()
            ),
            Self::RelativeArchiveVar(path) => write!(
                f,
                "CHEBY_RT_ARCHIVE must be an absolute path, but it is `{}`",
                path.display()
            ),
            Self::NoPack {
                platform,
                file,
                packs: None,
            } => write!(
                f,
                "this `cheby` has no runtime for `{platform}`; CHEBY_PACKS can name a directory \
                 that holds it as `{file}`"
            ),
            Self::NoPack {
                platform,
                file,
                packs: Some(packs),
            } => write!(
                f,
                "`{}`, which CHEBY_PACKS names, has no runtime for `{platform}`: there is no \
                 `{file}`",
                packs.display()
            ),
            Self::RelativePacksVar(path) => write!(
                f,
                "CHEBY_PACKS must be an absolute path, but it is `{}`",
                path.display()
            ),
            Self::BadArchive { path, message } => write!(
                f,
                "the runtime archive `{}` cannot be read ({message}); {BUILD_ARCHIVE}",
                path.display()
            ),
            Self::StaleArchive { path, symbol } => write!(
                f,
                "the runtime archive `{}` was built from other runtime sources than this `cheby` \
                 (it does not define `{symbol}`); {BUILD_ARCHIVE}",
                path.display()
            ),
            Self::RelativeLldVar(path) => write!(
                f,
                "CHEBY_LLD must be an absolute path, but it is `{}`",
                path.display()
            ),
            Self::MissingLld(path) => write!(
                f,
                "CHEBY_LLD names `{}`, which does not exist; it names the `lld` that `cheby build` \
                 links with",
                path.display()
            ),
            Self::BadEmbeddedLld(message) => write!(
                f,
                "the `lld` embedded in this `cheby` is damaged ({message}); reinstall `cheby`"
            ),
            Self::NoExecutables => write!(
                f,
                "`cheby build --target native` makes no executables on this system"
            ),
            Self::NoHostLibs(message) => write!(
                f,
                "`[native]` code is linked with the libraries of the C compiler, but {message}"
            ),
            Self::NoLinker => write!(
                f,
                "`cheby build` links with `lld`, but this `cheby` holds none, and `{}` is not in PATH; \
                 CHEBY_LLD can name one, such as the `rust-lld` of a Rust toolchain",
                linker::Flavor::host().file_name()
            ),
            Self::NoLld { lld, message } => write!(
                f,
                "`cheby build` links with `lld`, but `{}` could not be run: {message}",
                lld.display()
            ),
            Self::LldFailed { status, output } => {
                write!(f, "linking with `lld` failed ({status})")?;
                linker_output(f, output)
            }
        }
    }
}

/// A linker's output after its error's first line, unparsed (D-933).
fn linker_output(f: &mut fmt::Formatter<'_>, output: &str) -> fmt::Result {
    let output = output.trim_end();
    if output.is_empty() {
        Ok(())
    } else {
        write!(f, ":\n{output}")
    }
}

impl std::error::Error for LinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Record(error) => Some(error),
            Self::Object(_)
            | Self::Copies(_)
            | Self::Profiles(_)
            | Self::MissingArchive(_)
            | Self::RelativeArchiveVar(_)
            | Self::NoPack { .. }
            | Self::RelativePacksVar(_)
            | Self::BadArchive { .. }
            | Self::StaleArchive { .. }
            | Self::RelativeLldVar(_)
            | Self::MissingLld(_)
            | Self::BadEmbeddedLld(_)
            | Self::NoExecutables
            | Self::NoHostLibs(_)
            | Self::NoLinker
            | Self::NoLld { .. }
            | Self::LldFailed { .. }
            | Self::Io(_) => None,
        }
    }
}

impl From<RecordError> for LinkError {
    fn from(error: RecordError) -> Self {
        Self::Record(error)
    }
}
