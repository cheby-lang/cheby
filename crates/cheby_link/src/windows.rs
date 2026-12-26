//! The link for Windows (D-3163): `lld` alone as `lld-link`, with the
//! libraries of Microsoft that the caller fetched (D-2479, D-3130).
//!
//! - The flags are [`FLAGS`]. `/nodefaultlib` ignores the libraries that
//!   objects ask for in their own spelling (D-3134), and `/Brepro` writes a
//!   hash of the contents where a time would stand (D-934). `/opt:ref` drops
//!   what nothing reaches, with its record entries (D-3160), and
//!   `/opt:noicf` keeps two functions of the same code apart, since code
//!   compares their addresses.
//! - The C functions that the runtime supplies stand in for names that
//!   nothing else defines, with `/alternatename` (D-3158).
//! - The inputs are the objects, the runtime archive and the libraries, all in
//!   the objects' directory, where `lld-link` runs, and named relative to it
//!   ([`crate::pdb`], D-3213). It reads the objects' names from the file
//!   [`RESPONSE_FILE`] there, since the command line of a Windows program has
//!   at most 32,767 characters. The executable and its PDB are written there
//!   too, and the link then moves them into place.
//! - [`PDB_FLAGS`] ask for the PDB. Every path in it starts with `.`, and the
//!   executable holds the PDB's name alone.
//! - An object's file has its place in the link in its name
//!   ([`object_file`]): a file name on Windows has no `:`, is the same in
//!   both cases, and may not be a device's, such as `aux.obj`.
//! - [`REMOVED_VARS`] never reach `lld-link`, which would read options and
//!   directories from them (D-264).

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::link::{LLD_REMOVED_VARS, LinkJob};
use crate::{LinkError, debuggers, linker, msvc, pdb};

/// The flags before the output and the inputs.
pub const FLAGS: [&str; 5] = [
    "/nologo",
    "/nodefaultlib",
    "/Brepro",
    "/subsystem:console",
    "/opt:ref,noicf",
];

/// The flags of a link that writes a PDB, before its name (D-3211, D-3213).
pub const PDB_FLAGS: [&str; 3] = ["/debug", "/pdbaltpath:%_PDB%", "/pdbsourcepath:."];

/// The variables that `lld-link` reads itself, removed from its environment
/// with [`LLD_REMOVED_VARS`].
pub const REMOVED_VARS: [&str; 3] = ["LINK", "_LINK_", "LIB"];

/// The file in the objects' directory that lists the objects.
pub const RESPONSE_FILE: &str = "cb$objects.rsp";

/// The options for the C functions that the runtime supplies (D-3158).
#[must_use]
pub fn supplied() -> Vec<String> {
    cheby_runtime::c_library::SUPPLIED
        .iter()
        .map(|(name, own)| format!("/alternatename:{name}={own}"))
        .collect()
}

/// The file name of the object of `module`, at `index` in the link.
#[must_use]
pub fn object_file(index: usize, module: &str) -> String {
    format!("{index}.{}.obj", module.replace(['/', ':'], "%"))
}

/// The text of [`RESPONSE_FILE`] for the files `names`. No name has a
/// space, a quote or a backslash, so every quoting style reads it alike.
#[must_use]
pub fn response(names: &[String]) -> String {
    names
        .iter()
        .flat_map(|name| [name.as_str(), "\n"])
        .collect()
}

/// The files of the package's `libraries` for `job`, from the directories of
/// `LIB` (D-3166), and for C objects the old names of C functions, such as
/// `strdup`, when a directory there has them: they come with the compiler.
///
/// # Errors
///
/// The message for a library that no directory has.
pub fn native_libraries(job: &LinkJob<'_>) -> Result<Vec<PathBuf>, String> {
    let dirs = msvc::lib_dirs();
    let mut files = msvc::library_files(job.libraries, &dirs)?;
    if !job.c_objects.is_empty() {
        files.extend(msvc::library_files(&["oldnames".to_owned()], &dirs).unwrap_or_default());
    }
    Ok(files)
}

/// The command that links the objects in `objects` with `inputs`, the archive
/// and the libraries there, into `objects` under the name `output` with `lld`
/// alone (module documentation), and with `debug` into a PDB beside it.
#[must_use]
pub fn lld_command(
    lld: &Path,
    objects: &Path,
    output: &OsStr,
    inputs: &[PathBuf],
    debug: bool,
    formatters: bool,
) -> Command {
    let option = |name: &str, file: &OsStr| {
        let mut option = OsString::from(name);
        option.push(file);
        option
    };
    let mut cmd = linker::nameless_command(lld);
    for var in LLD_REMOVED_VARS.iter().chain(&REMOVED_VARS) {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .args(FLAGS)
        .args(supplied())
        .arg(option("/out:", output));
    if debug {
        cmd.args(PDB_FLAGS)
            .arg(option("/pdb:", &pdb::file_name(output)));
    }
    if formatters {
        cmd.arg(format!("/natvis:{}", debuggers::NATVIS_FILE));
    }
    cmd.arg(format!("@{RESPONSE_FILE}")).args(inputs);
    cmd
}

/// The names that the libraries `files` define, from their symbol indexes:
/// what a build for Windows from another host decides E0053 by (D-3185).
///
/// # Errors
///
/// [`LinkError::BadArchive`] for a file that cannot be read as an archive.
pub fn library_names(files: &[PathBuf]) -> Result<BTreeSet<String>, LinkError> {
    let mut names = BTreeSet::new();
    for path in files {
        let bad = |message: String| LinkError::BadArchive {
            path: path.clone(),
            message,
        };
        let bytes = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
        let file =
            object::read::archive::ArchiveFile::parse(&*bytes).map_err(|e| bad(e.to_string()))?;
        for symbol in file
            .symbols()
            .map_err(|e| bad(e.to_string()))?
            .into_iter()
            .flatten()
        {
            let symbol = symbol.map_err(|e| bad(e.to_string()))?;
            names.insert(String::from_utf8_lossy(symbol.name()).into_owned());
        }
    }
    Ok(names)
}
