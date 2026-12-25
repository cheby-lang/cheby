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
//!   `/pdbsourcepath:.` stands where the directory would.
//! - The runtime archive is linked without its own `CodeView`
//!   ([`without_codeview`]), which has the paths of the machine that built it:
//!   its functions have names in the PDB and no lines, as in a `.dSYM`
//!   (D-2924). `cargo xtask dist` does this to the archive of a release or a
//!   pack (D-3216), so only a link with a development build's copies it.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use object::LittleEndian as LE;
use object::pe;
use object::read::archive::ArchiveFile;
use object::read::coff::CoffHeader as _;

use crate::LinkError;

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
    /// Their names, relative to the objects' directory, in the link's order.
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

    /// Places the runtime archive at `path`, without its `CodeView`.
    pub(crate) fn archive(&mut self, path: &Path) -> Result<(), LinkError> {
        let mut bytes = std::fs::read(path).map_err(|e| io("read", path, &e))?;
        let changed = without_codeview(&mut bytes).map_err(|message| LinkError::BadArchive {
            path: path.to_owned(),
            message,
        })?;
        if !changed {
            return self.library(path);
        }
        let place = self.name(path);
        std::fs::write(&place, bytes).map_err(|e| io("write", &place, &e))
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
        let mut file = OsString::from(format!("{}.", self.names.len()));
        file.push(path.file_name().unwrap_or_default());
        let name = Path::new(LIBS_DIR).join(file);
        let place = self.objects.join(&name);
        self.names.push(name);
        place
    }
}

/// Renames the `CodeView` sections of every object of the archive `bytes`,
/// `.debug$S` and the like, to `.debug$X`, and says whether there was one.
/// `lld-link` keeps every `.debug$` section out of the executable, and
/// writes only the kinds it knows into the PDB. Nothing moves, so the
/// archive's index stays right.
///
/// # Errors
///
/// What is wrong with bytes that are no archive, or with a member's sections.
pub fn without_codeview(bytes: &mut [u8]) -> Result<bool, String> {
    const MARK: &[u8] = b".debug$";
    /// The name's last letter, which stands for no kind.
    const HIDDEN: u8 = b'X';
    let mut marks = Vec::new();
    let archive = ArchiveFile::parse(&*bytes).map_err(|e| e.to_string())?;
    for member in archive.members() {
        let member = member.map_err(|e| e.to_string())?;
        let data = member.data(&*bytes).map_err(|e| e.to_string())?;
        let start = member.file_range().0;
        // An import library's members, and any other file, have no sections.
        let mut offset = 0;
        let Ok(header) = pe::ImageFileHeader::parse(data, &mut offset) else {
            continue;
        };
        if !matches!(
            header.machine.get(LE),
            pe::IMAGE_FILE_MACHINE_AMD64 | pe::IMAGE_FILE_MACHINE_ARM64
        ) {
            continue;
        }
        let sections = header.sections(data, offset).map_err(|e| e.to_string())?;
        for (at, section) in (0_u64..).zip(sections.iter()) {
            if section.name.starts_with(MARK) && !section.name.ends_with(&[HIDDEN]) {
                let size = u64::try_from(size_of::<pe::ImageSectionHeader>()).unwrap_or(u64::MAX);
                // Where the name's last letter is.
                let mark = at
                    .checked_mul(size)
                    .and_then(|at| at.checked_add(start)?.checked_add(offset)?.checked_add(7))
                    .and_then(|at| usize::try_from(at).ok())
                    .ok_or("a section past the end")?;
                marks.push(mark);
            }
        }
    }
    for &mark in &marks {
        if let Some(byte) = bytes.get_mut(mark) {
            *byte = HIDDEN;
        }
    }
    Ok(!marks.is_empty())
}

fn io(what: &str, path: &Path, e: &std::io::Error) -> LinkError {
    LinkError::Io(format!("cannot {what} `{}`: {e}", path.display()))
}
