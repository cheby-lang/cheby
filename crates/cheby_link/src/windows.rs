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
//! - The inputs are the objects, the runtime archive and the libraries, each
//!   by its path. `lld-link` runs in the objects' directory, and reads the
//!   objects' names from the file [`RESPONSE_FILE`] there, since the command
//!   line of a Windows program has at most 32,767 characters.
//! - An object's file has its place in the link in its name
//!   ([`object_file`]): a file name on Windows has no `:`, is the same in
//!   both cases, and may not be a device's, such as `aux.obj`.
//! - [`REMOVED_VARS`] never reach `lld-link`, which would read options and
//!   directories from them (D-264).

use std::path::Path;
use std::process::Command;

use crate::link::{LLD_REMOVED_VARS, LinkJob};
use crate::linker::{self, Flavor};

/// The flags before the output and the inputs.
pub const FLAGS: [&str; 5] = [
    "/nologo",
    "/nodefaultlib",
    "/Brepro",
    "/subsystem:console",
    "/opt:ref,noicf",
];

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

/// The command that links the objects in `objects` with `job`'s archive and
/// Microsoft's libraries into `staged` with `lld` alone (module
/// documentation).
#[must_use]
pub fn lld_command(lld: &Path, job: &LinkJob<'_>, objects: &Path, staged: &Path) -> Command {
    let mut out = std::ffi::OsString::from("/out:");
    out.push(staged);
    let mut cmd = linker::command(lld, Flavor::Coff);
    for var in LLD_REMOVED_VARS.iter().chain(&REMOVED_VARS) {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .args(FLAGS)
        .args(supplied())
        .arg(out)
        .arg(format!("@{RESPONSE_FILE}"))
        .arg(job.archive)
        .args(job.system);
    cmd
}
