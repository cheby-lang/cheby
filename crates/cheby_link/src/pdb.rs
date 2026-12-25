//! The PDB of an executable for Windows (D-2480, D-3211), which `lld-link`
//! writes from the `CodeView` of the objects ([`crate::codeview`]), and the
//! files of the link that keep the build machine out of it (D-3213).
//!
//! - It is beside the executable, under the name of [`file_name`]: `app.pdb`
//!   for `app.exe`. The executable names it without a directory, and a
//!   debugger looks beside the executable first.
//! - `lld-link` writes its command line, its own path, its directory and the
//!   path of every input into a PDB. So every name on the line is relative to
//!   the objects' directory, where [`Inputs`] places the archive and the
//!   libraries under `libs/`, `lld-link` is started by its bare name, and
//!   `/pdbsourcepath:.` stands where the directory would. The names are the
//!   same ones on every host, as is `lld-link.exe` for `lld` itself
//!   (D-3254).
//! - The runtime archive is linked without its own `CodeView` and without
//!   the directories of its members' names ([`strip_archive`]), which are
//!   paths of the machine that built it: its functions have names in the PDB
//!   and no lines, as in a `.dSYM` (D-2924). `cargo xtask dist` strips the
//!   archive of a release or a pack the same way (D-3222), so only a link with
//!   a development build's copies it.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::LinkError;
use crate::strip::strip_archive;

/// The directory in the objects' directory for the archive and libraries.
const LIBS_DIR: &str = "libs";

/// The name of the PDB of the executable `name`: `app.pdb` for `app.exe`,
/// and `.pdb` after any other name.
#[must_use]
pub fn file_name(name: &OsStr) -> OsString {
    let path = Path::new(name);
    let exe = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    let mut out = if exe {
        path.file_stem().unwrap_or(name).to_owned()
    } else {
        name.to_owned()
    };
    out.push(".pdb");
    out
}

/// The archive and the libraries of a link in the objects' directory.
#[derive(Debug)]
pub(crate) struct Inputs<'a> {
    objects: &'a Path,
    /// Their names, relative to the objects' directory, in the link's order,
    /// spelled the same way on every host (D-3254).
    pub names: Vec<PathBuf>,
}

impl<'a> Inputs<'a> {
    /// No input yet, and the directory for them in `objects`.
    pub(crate) fn new(objects: &'a Path) -> Result<Self, LinkError> {
        let dir = objects.join(LIBS_DIR);
        std::fs::create_dir(&dir).map_err(|e| io("create", &dir, &e))?;
        Ok(Self {
            objects,
            names: Vec::new(),
        })
    }

    /// Places the runtime archive at `path`, stripped.
    pub(crate) fn archive(&mut self, path: &Path) -> Result<(), LinkError> {
        let bytes = std::fs::read(path).map_err(|e| io("read", path, &e))?;
        let stripped = strip_archive(&bytes).map_err(|message| LinkError::BadArchive {
            path: path.to_owned(),
            message,
        })?;
        let Some(stripped) = stripped else {
            return self.library(path);
        };
        let place = self.name(path);
        std::fs::write(&place, stripped).map_err(|e| io("write", &place, &e))
    }

    /// Places the library at `path` as it is, without a copy where the
    /// system can.
    pub(crate) fn library(&mut self, path: &Path) -> Result<(), LinkError> {
        let place = self.name(path);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(path, &place);
        #[cfg(not(unix))]
        let linked = std::fs::hard_link(path, &place);
        if linked.is_ok() {
            return Ok(());
        }
        std::fs::copy(path, &place)
            .map(|_| ())
            .map_err(|e| io("copy", path, &e))
    }

    /// Names the next input, the file at `path`: its place in the link comes
    /// first, since two directories may have a library of one name.
    fn name(&mut self, path: &Path) -> PathBuf {
        let mut name = OsString::from(format!("{LIBS_DIR}/{}.", self.names.len()));
        name.push(path.file_name().unwrap_or_default());
        let place = self.objects.join(&name);
        self.names.push(name.into());
        place
    }
}

fn io(what: &str, path: &Path, e: &std::io::Error) -> LinkError {
    LinkError::Io(format!("cannot {what} `{}`: {e}", path.display()))
}
