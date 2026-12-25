//! Which `lld` links (D-2601, D-3180): the executables of `cheby build` and
//! the shared libraries of packages with C code ([`crate::native`]). In this
//! order:
//!
//! 1. the one that `CHEBY_LLD` names;
//! 2. the one embedded in `cheby` (D-2599), written into the cache under its
//!    hash (D-2600), or into a command's own directory without a cache;
//! 3. the `rust-lld` of the toolchain that built a `cheby` which embeds
//!    none;
//! 4. the host flavor's program in `PATH` (`ld.lld`, `ld64.lld` or
//!    `lld-link`).
//!
//! Without one the command is a tool error: nothing else links (D-2474).

use std::path::{Path, PathBuf};

use cheby_link::linker::{self, Flavor};

use crate::aot::link_error;
use crate::{Cache, Error};

/// The `lld` of a command.
#[derive(Clone, Debug)]
pub(crate) struct Lld {
    /// The executable.
    pub path: PathBuf,
    /// What stands for it in a key: the embedded one's hash, which names no
    /// path of the cache, and for another its path and length.
    pub identity: Vec<u8>,
}

/// Where the embedded `lld` is written.
#[derive(Clone, Copy)]
pub(crate) enum Place<'a> {
    Cache(&'a Cache),
    Directory(&'a Path),
}

/// The `lld` to link with (module documentation).
///
/// # Errors
///
/// A tool error for a `CHEBY_LLD` that names no file, a damaged or
/// unwritable embedded `lld`, and when there is none.
pub(crate) fn find(place: Place<'_>) -> Result<Lld, Error> {
    let named = std::env::var_os(linker::LLD_VAR);
    if let Some(path) = linker::named_lld(named.as_deref()).map_err(link_error)? {
        return Ok(of_path(path));
    }
    if let Some(lld) = linker::embedded() {
        return Ok(Lld {
            path: written(lld, place)?,
            identity: lld.hash.as_bytes().to_vec(),
        });
    }
    linker::toolchain_lld()
        .or_else(|| linker::lld_on_path(std::env::var_os("PATH").as_deref(), Flavor::host()))
        .map(of_path)
        .ok_or_else(|| link_error(cheby_link::LinkError::NoLinker))
}

/// The `lld` at `path`.
fn of_path(path: PathBuf) -> Lld {
    let length = std::fs::metadata(&path).map_or(0, |meta| meta.len());
    let mut identity = path.as_os_str().as_encoded_bytes().to_vec();
    identity.push(0);
    identity.extend(length.to_le_bytes());
    Lld { path, identity }
}

/// The file of the embedded `lld`, written when it is not there.
fn written(lld: &linker::Embedded, place: Place<'_>) -> Result<PathBuf, Error> {
    let file = Flavor::host().file_name();
    match place {
        Place::Cache(cache) => {
            if let Some(path) = cache.store.linker(lld.hash, &file, lld.len) {
                return Ok(path);
            }
            let bytes = lld.decompress().map_err(link_error)?;
            cache
                .store
                .write_linker(lld.hash, &file, &bytes)
                .map_err(|e| Error::new(format!("cannot write the linker into the cache: {e}")))
        }
        Place::Directory(dir) => {
            let path = dir.join(&file);
            let bytes = lld.decompress().map_err(link_error)?;
            write_program(&path, &bytes)
                .map_err(|e| Error::new(format!("cannot write `{}`: {e}", path.display())))?;
            Ok(path)
        }
    }
}

/// Writes the program `path`, which only its owner may run.
fn write_program(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o700);
    }
    options.open(path)?.write_all(bytes)
}
