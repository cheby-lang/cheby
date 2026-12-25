//! The linker `lld` (D-2472): which one a build runs, and the one
//! embedded in `cheby` with the feature `bundled-linker`.
//!
//! - [`Embedded`] is the `lld` executable that a `cheby` built with the
//!   feature holds, compressed with zstd, with the length and the hash of
//!   the uncompressed bytes, which the build script computes (D-2599).
//!   `cheby_cli` registers it with [`set_embedded`] as it starts, and the
//!   driver writes it into the build cache under its hash the first time a
//!   build needs it (D-2600).
//! - [`named_lld`] reads `CHEBY_LLD`, an absolute path to an `lld`
//!   executable of any name, and [`lld_on_path`] looks for the host's
//!   flavor name in `PATH` (D-2601).
//! - [`toolchain_lld`] is the `rust-lld` of the Rust toolchain that built
//!   a `cheby` without the feature, so that a development build links with
//!   nothing set (D-3180).
//! - [`Flavor`] names lld's three drivers. lld picks one from the name it
//!   is run under or from a leading `-flavor <name>`, so one executable
//!   links ELF, Mach-O and COFF (D-2472).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::LinkError;

/// The variable that names an `lld` executable (D-2601).
pub const LLD_VAR: &str = "CHEBY_LLD";

/// The directory under the cache's `v1/` where the embedded `lld` is
/// written, one directory per hash (D-2600).
pub const CACHE_DIR: &str = "linker";

/// One of lld's three drivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// ELF: `ld.lld`, for Linux.
    Elf,
    /// Mach-O: `ld64.lld`, for macOS.
    MachO,
    /// COFF: `lld-link`, for Windows.
    Coff,
}

impl Flavor {
    /// The flavor of the host's executables.
    #[must_use]
    pub const fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::MachO
        } else if cfg!(windows) {
            Self::Coff
        } else {
            Self::Elf
        }
    }

    /// The value of lld's `-flavor` option.
    #[must_use]
    pub const fn option(self) -> &'static str {
        match self {
            Self::Elf => "gnu",
            Self::MachO => "darwin",
            Self::Coff => "link",
        }
    }

    /// The name lld is run under for this flavor, without an extension:
    /// the one looked for in `PATH` (D-2601).
    #[must_use]
    pub const fn program(self) -> &'static str {
        match self {
            Self::Elf => "ld.lld",
            Self::MachO => "ld64.lld",
            Self::Coff => "lld-link",
        }
    }

    /// [`Flavor::program`] with the host's extension for executables:
    /// the file name of the embedded `lld` in the cache (D-2600).
    #[must_use]
    pub fn file_name(self) -> String {
        format!("{}{}", self.program(), std::env::consts::EXE_SUFFIX)
    }
}

/// The `lld` embedded in `cheby` with the feature `bundled-linker`
/// (D-2599): its bytes compressed as one zstd frame with a checksum, and
/// the length and hash of the uncompressed bytes.
#[derive(Clone, Copy, Debug)]
pub struct Embedded {
    /// SipHash-1-3 128 with zero keys of the uncompressed bytes, as 32
    /// lowercase hex digits: the name of its directory in the cache.
    pub hash: &'static str,
    /// The uncompressed length.
    pub len: u64,
    /// The zstd frame.
    pub zstd: &'static [u8],
}

impl Embedded {
    /// The uncompressed executable.
    ///
    /// # Errors
    ///
    /// [`LinkError::BadEmbeddedLld`] when the frame does not decode, its
    /// checksum does not match, or the length is not [`Embedded::len`]:
    /// the `cheby` binary is damaged.
    pub fn decompress(&self) -> Result<Vec<u8>, LinkError> {
        let bad = |message: String| LinkError::BadEmbeddedLld(message);
        let capacity = usize::try_from(self.len).map_err(|e| bad(e.to_string()))?;
        let mut out = Vec::with_capacity(capacity);
        let mut decoder = ruzstd::decoding::FrameDecoder::new();
        decoder
            .decode_all_to_vec(self.zstd, &mut out)
            .map_err(|e| bad(e.to_string()))?;
        match (
            decoder.get_checksum_from_data(),
            decoder.get_calculated_checksum(),
        ) {
            (Some(stored), Some(computed)) if stored == computed => {}
            (stored, computed) => {
                return Err(bad(format!(
                    "the zstd frame's checksum is {stored:?}, but its data's is {computed:?}"
                )));
            }
        }
        if u64::try_from(out.len()).ok() != Some(self.len) {
            return Err(bad(format!(
                "{} bytes decompressed, but the build recorded {}",
                out.len(),
                self.len
            )));
        }
        Ok(out)
    }
}

/// The `lld` embedded in the running `cheby`, which `cheby_cli`
/// registers as it starts (D-2599).
static EMBEDDED: OnceLock<Embedded> = OnceLock::new();

/// Registers the `lld` embedded in the running `cheby` (D-2599). A
/// second call changes nothing.
pub fn set_embedded(lld: Embedded) {
    let _ = EMBEDDED.set(lld);
}

/// The `lld` embedded in the running `cheby`, if any (D-2599).
#[must_use]
pub fn embedded() -> Option<&'static Embedded> {
    EMBEDDED.get()
}

/// The `lld` that `value`, the value of `CHEBY_LLD`, names, when it is
/// set and not empty (D-2601). Its file name may be any, such as
/// `rust-lld` or `ld.lld-23`.
///
/// # Errors
///
/// [`LinkError::RelativeLldVar`] for a relative path, and
/// [`LinkError::MissingLld`] when no file is there.
pub fn named_lld(value: Option<&OsStr>) -> Result<Option<PathBuf>, LinkError> {
    let Some(path) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(LinkError::RelativeLldVar(path));
    }
    if path.is_file() {
        Ok(Some(path))
    } else {
        Err(LinkError::MissingLld(path))
    }
}

/// The `rust-lld` of the Rust toolchain that built this `cheby` for its own
/// host, from `build.rs` (D-3180): `None` with the feature
/// `bundled-linker`, for a toolchain without the file, and when it is gone.
/// On Windows it is the build's copy under the name [`COFF_NAME`] (D-3254)
/// while that is there, which it is not after `cargo install`.
#[must_use]
pub fn toolchain_lld() -> Option<PathBuf> {
    [
        option_env!("CHEBY_TOOLCHAIN_LLD_COPY"),
        option_env!("CHEBY_TOOLCHAIN_LLD"),
    ]
    .into_iter()
    .flatten()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

/// The first file named [`Flavor::file_name`] in the directories of
/// `path`, the value of `PATH` (D-2601). Relative and empty entries are
/// skipped, so the result never depends on the working directory.
#[must_use]
pub fn lld_on_path(path: Option<&OsStr>, flavor: Flavor) -> Option<PathBuf> {
    let name = flavor.file_name();
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
}

/// A command that runs `lld` at `path` as `flavor`'s driver, whatever
/// the file is named: `-flavor` comes first (D-2472).
#[must_use]
pub fn command(lld: &Path, flavor: Flavor) -> Command {
    let mut cmd = Command::new(lld);
    cmd.args(["-flavor", flavor.option()]);
    cmd
}

/// The name of `lld` in every PDB (D-3254), that of [`Embedded`] in the cache
/// on Windows, where `lld` reads its name from the system.
pub const COFF_NAME: &str = "lld-link.exe";

/// [`command`] for COFF that tells `lld` a bare name as its own, since
/// `lld-link` writes that into a PDB (D-3213). Elsewhere than on Windows it
/// is [`COFF_NAME`]. Windows gives a program the name of its file, which is
/// that name but for an `lld` of another name, from `CHEBY_LLD` for example,
/// and finds the program of a bare name in the `PATH` that the command sets,
/// which `lld` does not read.
#[must_use]
pub fn nameless_command(lld: &Path) -> Command {
    #[cfg(windows)]
    if let (Some(dir), Some(name)) = (lld.parent(), lld.file_name()) {
        let mut cmd = command(Path::new(name), Flavor::Coff);
        cmd.env("PATH", dir);
        return cmd;
    }
    let cmd = command(lld, Flavor::Coff);
    #[cfg(unix)]
    let cmd = {
        let mut cmd = cmd;
        std::os::unix::process::CommandExt::arg0(&mut cmd, COFF_NAME);
        cmd
    };
    cmd
}
