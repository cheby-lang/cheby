//! The runtime archive [`ARCHIVE_FILE`] (D-928): where `cheby build`
//! finds it (D-929) and whether it was built from the runtime this
//! compiler was built with (D-930).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use object::read::archive::ArchiveFile;
use object::{Object as _, ObjectSymbol as _};

use crate::LinkError;

/// The archive's file name, as cargo names a static library on the host.
pub const ARCHIVE_FILE: &str = archive_file(cfg!(windows));

/// The archive's file name, as cargo names a static library for a target
/// that is Windows or not.
#[must_use]
pub const fn archive_file(windows: bool) -> &'static str {
    if windows {
        "cheby_rt_exe.lib"
    } else {
        "libcheby_rt_exe.a"
    }
}

/// The hidden variable that names the archive instead (D-929).
pub const ARCHIVE_VAR: &str = "CHEBY_RT_ARCHIVE";

/// The hidden variable that names the directory of the other platforms' packs
/// (D-3184): `<platform>/` holds each one's archive.
pub const PACKS_VAR: &str = "CHEBY_PACKS";

/// The archive embedded in `cheby` (D-2115), which `cheby_cli` registers
/// as it starts.
static EMBEDDED: OnceLock<&'static [u8]> = OnceLock::new();

/// Registers the runtime archive embedded in the running `cheby`
/// (D-2115). A second call changes nothing.
pub fn set_embedded(bytes: &'static [u8]) {
    let _ = EMBEDDED.set(bytes);
}

/// The archive embedded in the running `cheby`, if any (D-2115).
pub fn embedded() -> Option<&'static [u8]> {
    EMBEDDED.get().copied()
}

/// The archive that `override_path`, the value of `CHEBY_RT_ARCHIVE`,
/// names, when it is set and not empty (D-929).
///
/// # Errors
///
/// [`LinkError::RelativeArchiveVar`] for a relative path, and
/// [`LinkError::MissingArchive`] when the file does not exist.
pub fn named_archive(override_path: Option<&OsStr>) -> Result<Option<PathBuf>, LinkError> {
    let Some(path) = override_path.filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(LinkError::RelativeArchiveVar(path));
    }
    if path.is_file() {
        Ok(Some(path))
    } else {
        Err(LinkError::MissingArchive(path))
    }
}

/// The runtime archive: the absolute path `override_path` names (the
/// value of `CHEBY_RT_ARCHIVE`, D-929), or [`ARCHIVE_FILE`] in the
/// directory of `exe`, the running `cheby`.
///
/// # Errors
///
/// [`LinkError::RelativeArchiveVar`] for a relative `override_path`, and
/// [`LinkError::MissingArchive`] when the file does not exist.
pub fn find_archive(override_path: Option<&OsStr>, exe: &Path) -> Result<PathBuf, LinkError> {
    if let Some(path) = named_archive(override_path)? {
        return Ok(path);
    }
    let path = exe
        .parent()
        .map_or_else(|| PathBuf::from(ARCHIVE_FILE), |dir| dir.join(ARCHIVE_FILE));
    if path.is_file() {
        Ok(path)
    } else {
        Err(LinkError::MissingArchive(path))
    }
}

/// The archive of the pack for `platform`, which is Windows or not, in the
/// directory `packs`, the value of [`PACKS_VAR`] (D-3184).
///
/// # Errors
///
/// [`LinkError::NoPack`] without a directory or without the file in it, and
/// [`LinkError::RelativePacksVar`] for a relative one.
pub fn pack_archive(
    packs: Option<&OsStr>,
    platform: &str,
    windows: bool,
) -> Result<PathBuf, LinkError> {
    let file = format!("{platform}/{}", archive_file(windows));
    let none = |packs| LinkError::NoPack {
        platform: platform.to_owned(),
        file: file.clone(),
        packs,
    };
    let Some(packs) = packs.filter(|path| !path.is_empty()) else {
        return Err(none(None));
    };
    let packs = Path::new(packs);
    if !packs.is_absolute() {
        return Err(LinkError::RelativePacksVar(packs.to_owned()));
    }
    let path = packs.join(&file);
    if path.is_file() {
        Ok(path)
    } else {
        Err(none(Some(packs.to_owned())))
    }
}

/// Checks that `archive` defines `symbol`, the runtime ID's of its platform
/// (`abi::sym::RUNTIME_ID_SYMBOL` for the host's; Mach-O adds an underscore), so
/// it was built from the same runtime sources (D-930). It reads the
/// archive's symbol index, and the members' symbol tables only when the
/// archive has no index.
///
/// # Errors
///
/// [`LinkError::BadArchive`] when the file cannot be read or is not an
/// archive, and [`LinkError::StaleArchive`] when the symbol is missing.
pub fn check_runtime_id(archive: &Path, symbol: &str) -> Result<(), LinkError> {
    let bad = |message: String| LinkError::BadArchive {
        path: archive.to_owned(),
        message,
    };
    let bytes = std::fs::read(archive).map_err(|e| bad(e.to_string()))?;
    let file = ArchiveFile::parse(&*bytes).map_err(|e| bad(e.to_string()))?;
    let wanted = |name: &[u8]| {
        name == symbol.as_bytes() || name.strip_prefix(b"_") == Some(symbol.as_bytes())
    };
    if let Some(index) = file.symbols().map_err(|e| bad(e.to_string()))? {
        for entry in index {
            let entry = entry.map_err(|e| bad(e.to_string()))?;
            if wanted(entry.name()) {
                return Ok(());
            }
        }
    } else if members_define(&file, &bytes, &wanted) {
        return Ok(());
    }
    Err(LinkError::StaleArchive {
        path: archive.to_owned(),
        symbol: symbol.to_owned(),
    })
}

/// Whether a member object of an archive without a symbol index defines
/// a global symbol `wanted` accepts.
fn members_define(file: &ArchiveFile<'_>, bytes: &[u8], wanted: &dyn Fn(&[u8]) -> bool) -> bool {
    file.members().flatten().any(|member| {
        let Ok(data) = member.data(bytes) else {
            return false;
        };
        let Ok(object) = object::File::parse(data) else {
            return false;
        };
        object
            .symbols()
            .any(|s| s.is_definition() && s.is_global() && s.name_bytes().is_ok_and(wanted))
    })
}
