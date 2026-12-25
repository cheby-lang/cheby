//! Microsoft's libraries that a link for Windows needs (D-2479, ADR-0103):
//! the pinned packages, the acceptance of their licence terms, and the
//! fetch into the build cache (D-3130 to D-3134).
//!
//! [`windows_libs`] is what `cheby build` calls before it links for a
//! Windows platform, and nothing else calls it, so no other build asks or
//! fetches:
//!
//! 1. The list, `pinned.txt`, must have every library of [`LIBRARIES`] for
//!    the platform.
//! 2. The licence terms that the list names must have been accepted on this
//!    machine: [`RECORD`] in the cache's `v1/windows/` names them. If not,
//!    [`LICENSE_VAR`] accepts them, or a `yes` at a prompt when standard
//!    input and standard error are a terminal. Otherwise the build is a
//!    tool error that names both ways.
//! 3. The libraries are in `v1/windows/<platform>-<id>/`, where the ID is a
//!    hash of what the list pins for the platform. If one is missing there
//!    or has another length, each package is downloaded from Microsoft with
//!    the `curl` on `PATH`, its length and hash are checked before anything
//!    reads it, its libraries are unpacked, and the directory is renamed
//!    into place.
//!
//! So a build with a full cache needs no network, and every host links the
//! same bytes (D-264).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

pub use self::list::{Hash, LibFile, List, Package, Terms};
pub use self::sha512::sha512_hex;
use crate::fetch::{HTTPS, Origin, WorkDir, download};
use crate::{Cache, Error};

mod list;
mod sha512;
#[cfg(test)]
mod tests;
pub mod zip;

/// The variable that accepts Microsoft's licence terms in a script, with
/// the value [`ACCEPT`] (D-3133).
pub const LICENSE_VAR: &str = "CHEBY_MICROSOFT_LICENSE";

/// The hidden variable that names a directory with the libraries in it, as
/// the cache's `v1/windows/` keeps them with the record of the acceptance
/// (D-3165). A build then takes them from there and fetches nothing.
pub const LIBS_VAR: &str = "CHEBY_WINDOWS_LIBS";

/// The one value of [`LICENSE_VAR`].
pub const ACCEPT: &str = "accept";

/// The file in `v1/windows/` that records which terms were accepted.
pub const RECORD: &str = "accepted-terms";

/// The libraries of a link for Windows, in the order it names them
/// (D-3130): the static C runtime, then the import libraries that define
/// the names the runtime archive leaves undefined. Rust's `std` carries its
/// own imports of every other system library.
pub const LIBRARIES: &[&str] = &[
    "libcmt.lib",
    "libvcruntime.lib",
    "libucrt.lib",
    "kernel32.lib",
    "ntdll.lib",
    "advapi32.lib",
    "userenv.lib",
    "bcrypt.lib",
];

/// The text of the pinned list.
pub const PINNED: &str = include_str!("pinned.txt");

/// The hosts of Microsoft that the packages come from, as their URLs start.
pub const HOSTS: &[&str] = &[
    "https://api.nuget.org/",
    "https://download.visualstudio.microsoft.com/",
];

/// The command that messages name.
const BY: &str = "cheby build";

/// The architecture of a Windows platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    /// x86-64.
    X86_64,
    /// aarch64.
    Aarch64,
}

impl Arch {
    /// The architecture of the Windows that `cheby` runs on.
    #[must_use]
    pub const fn host() -> Option<Self> {
        if cfg!(all(windows, target_arch = "x86_64")) {
            Some(Self::X86_64)
        } else if cfg!(all(windows, target_arch = "aarch64")) {
            Some(Self::Aarch64)
        } else {
            None
        }
    }

    /// The platform's name (§13.1).
    #[must_use]
    pub const fn platform(self) -> &'static str {
        match self {
            Self::X86_64 => "windows-x86_64",
            Self::Aarch64 => "windows-aarch64",
        }
    }
}

/// The libraries in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsLibs {
    /// The directory that holds them, and nothing else.
    pub dir: PathBuf,
}

impl WindowsLibs {
    /// The files of [`LIBRARIES`], in its order. A link names each, with
    /// `/nodefaultlib`, so `lld-link` looks for no other name that an object
    /// asks for in its own spelling (D-3134).
    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        LIBRARIES.iter().map(|name| self.dir.join(name)).collect()
    }
}

/// How a person is asked: gets the question, and returns the line they
/// typed.
pub type Ask<'a> = &'a mut dyn FnMut(&str) -> io::Result<String>;

/// What [`locate`] works with.
pub struct Request<'a> {
    /// The pinned list.
    pub list: &'a List,
    /// The platform that is built for.
    pub arch: Arch,
    /// The cache's `v1/windows/`.
    pub dir: &'a Path,
    /// The value of [`LICENSE_VAR`].
    pub variable: Option<OsString>,
    /// Asks a person; `None` without a terminal.
    pub ask: Option<Ask<'a>>,
    /// The options of `curl` that say what it may read: [`HTTPS`], but in
    /// tests.
    pub options: &'static [&'static str],
}

impl std::fmt::Debug for Request<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("arch", &self.arch)
            .field("dir", &self.dir)
            .field("variable", &self.variable)
            .field("ask", &self.ask.is_some())
            .finish_non_exhaustive()
    }
}

/// The libraries that a link for `arch` needs, fetched into `cache` the
/// first time (D-2479). Asks on a terminal whether the user accepts
/// Microsoft's terms, when that is not recorded yet.
///
/// # Errors
///
/// Those of [`locate`].
pub fn windows_libs(cache: &Cache, arch: Arch) -> Result<WindowsLibs, Error> {
    let list = List::parse(PINNED)
        .map_err(|e| Error::new(format!("the list of Microsoft's packages is damaged: {e}")))?;
    if let Some(dir) = std::env::var_os(LIBS_VAR).filter(|dir| !dir.is_empty()) {
        return named(&list, arch, Path::new(&dir));
    }
    let mut ask = ask_on_terminal;
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    locate(Request {
        list: &list,
        arch,
        dir: &cache.windows_dir(),
        variable: std::env::var_os(LICENSE_VAR),
        ask: if terminal { Some(&mut ask) } else { None },
        options: HTTPS,
    })
}

/// The libraries for `arch` in `dir`, which [`LIBS_VAR`] names.
///
/// # Errors
///
/// A relative path, terms without a record there, and a missing library.
pub fn named(list: &List, arch: Arch, dir: &Path) -> Result<WindowsLibs, Error> {
    if !dir.is_absolute() {
        return Err(Error::new(format!(
            "{LIBS_VAR} must be an absolute path, but it is `{}`",
            dir.display()
        )));
    }
    accepted(dir, &list.terms)
        .then(|| kept(list, arch, dir))
        .flatten()
        .ok_or_else(|| {
            Error::new(format!(
                "{LIBS_VAR} names `{}`, which does not hold the libraries of Microsoft that this \
                 `cheby` links for {} with a record of their accepted terms",
                dir.display(),
                arch.platform()
            ))
        })
}

/// Prints `question` on standard error and reads a line of standard input.
///
/// # Errors
///
/// When either stream fails.
pub fn ask_on_terminal(question: &str) -> io::Result<String> {
    let mut stderr = io::stderr().lock();
    stderr.write_all(question.as_bytes())?;
    stderr.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer)
}

/// The libraries of `request`'s platform: those in its directory, else
/// fetched, once the terms are accepted.
///
/// # Errors
///
/// A list without a library of the platform, terms that were not accepted,
/// a directory that cannot be written, a missing `curl`, a failed download,
/// and a package that is not the pinned one or lacks a library.
pub fn locate(request: Request<'_>) -> Result<WindowsLibs, Error> {
    let Request {
        list,
        arch,
        dir,
        variable,
        ask,
        options,
    } = request;
    let platform = arch.platform();
    let has = |name: &str| {
        list.of(platform)
            .any(|package| package.files.iter().any(|file| file.name == name))
    };
    // Before the question: nobody should accept terms for nothing.
    if let Some(missing) = LIBRARIES.iter().find(|name| !has(name)) {
        return Err(Error::new(format!(
            "this `cheby` has no pinned package for Microsoft's `{missing}`, so it cannot link \
             for {platform}"
        )));
    }
    if !accepted(dir, &list.terms) {
        let size = list
            .of(platform)
            .fold(0_u64, |n, p| n.saturating_add(p.size));
        let what = format!("a build for {platform}");
        let how = accept(&list.terms, &what, size, variable.as_deref(), ask)?;
        record(dir, &list.terms, how)?;
    }
    if let Some(libs) = kept(list, arch, dir) {
        return Ok(libs);
    }
    let libs = place(list, arch, dir);
    fetch(list, platform, dir, &libs.dir, options)?;
    Ok(libs)
}

/// The libraries for `arch` that were fetched into `dir` before, or
/// `None`. Never asks and never downloads.
#[must_use]
pub fn kept(list: &List, arch: Arch, dir: &Path) -> Option<WindowsLibs> {
    let libs = place(list, arch, dir);
    complete(&libs.dir, list, arch.platform()).then_some(libs)
}

/// Where the libraries for `arch` are kept in `dir`.
fn place(list: &List, arch: Arch, dir: &Path) -> WindowsLibs {
    let platform = arch.platform();
    WindowsLibs {
        dir: dir.join(format!("{platform}-{}", list.id(platform))),
    }
}

/// How terms were accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// With `yes` at the prompt.
    Prompt,
    /// Through [`LICENSE_VAR`].
    Variable,
}

/// Asks whether the user accepts `terms`, for `what`, which downloads
/// `size` bytes: `variable`, the value of [`LICENSE_VAR`], answers, else a
/// person through `ask` (D-3133).
///
/// # Errors
///
/// A variable of another value, an answer other than `yes`, and no way to
/// ask.
pub fn accept(
    terms: &[Terms],
    what: &str,
    size: u64,
    variable: Option<&OsStr>,
    ask: Option<Ask<'_>>,
) -> Result<How, Error> {
    if let Some(value) = variable.filter(|value| !value.is_empty()) {
        return if value == ACCEPT {
            Ok(How::Variable)
        } else {
            Err(Error::new(format!(
                "{LICENSE_VAR} must be `{ACCEPT}`, which accepts Microsoft's licence terms, not \
                 `{}`",
                value.display()
            )))
        };
    }
    let named: Vec<String> = terms
        .iter()
        .map(|Terms { url, title }| format!("  {title}: {url}\n"))
        .collect();
    let named = named.concat();
    let Some(ask) = ask else {
        return Err(Error::new(format!(
            "{what} needs libraries of Microsoft, whose licence terms have not been accepted on \
             this machine: run it on a terminal, which asks, or set `{LICENSE_VAR}={ACCEPT}` to \
             accept them. The terms are Microsoft's:\n{}",
            named.trim_end()
        )));
    };
    let answer = ask(&format!(
        "{} needs libraries of Microsoft, which `cheby` downloads from Microsoft ({} MB) and \
         keeps in the build cache.\nThey come under Microsoft's licence terms:\n{named}Do you \
         accept these terms? Type `yes` to accept: ",
        capitalized(what),
        size.div_ceil(1_000_000)
    ))
    .map_err(|e| Error::new(format!("cannot read the answer: {e}")))?;
    if answer.trim().eq_ignore_ascii_case("yes") {
        Ok(How::Prompt)
    } else {
        Err(Error::new(format!(
            "Microsoft's licence terms were not accepted, so nothing was downloaded, and {what} \
             cannot go on"
        )))
    }
}

/// `text` with its first letter in upper case.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).collect()
}

/// Whether the record in `dir` names each of `terms`.
#[must_use]
pub fn accepted(dir: &Path, terms: &[Terms]) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(RECORD)) else {
        return false;
    };
    terms
        .iter()
        .all(|terms| text.lines().any(|line| line == terms.url))
}

/// Records in `dir` that `terms` were accepted, and `how`.
///
/// # Errors
///
/// When the record cannot be written.
pub fn record(dir: &Path, terms: &[Terms], how: How) -> Result<(), Error> {
    let path = dir.join(RECORD);
    let how = match how {
        How::Prompt => "with `yes` at a prompt of `cheby`".to_owned(),
        How::Variable => format!("through {LICENSE_VAR}={ACCEPT}"),
    };
    let mut text = format!("Licence terms of Microsoft that were accepted here, {how}:\n");
    for terms in terms {
        text.push_str(&terms.url);
        text.push('\n');
    }
    fs::create_dir_all(dir)
        .and_then(|()| fs::write(&path, text))
        .map_err(|e| Error::new(format!("cannot write `{}`: {e}", path.display())))
}

/// Whether `dir` holds every library of `platform` at its length. The bytes
/// were checked when they were fetched (D-2116 does the same).
fn complete(dir: &Path, list: &List, platform: &str) -> bool {
    list.of(platform).all(|package| {
        package.files.iter().all(|file| {
            fs::metadata(dir.join(&file.name))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
        })
    })
}

/// Fetches the packages of `platform` and puts their libraries into `to`, a
/// directory of `parent`.
fn fetch(
    list: &List,
    platform: &str,
    parent: &Path,
    to: &Path,
    options: &'static [&'static str],
) -> Result<(), Error> {
    let work = WorkDir::new(parent, "Microsoft's libraries")?;
    let libs = work.path().join("libs");
    let write_error =
        |path: &Path, e: &io::Error| Error::new(format!("cannot write `{}`: {e}", path.display()));
    fs::create_dir(&libs).map_err(|e| write_error(&libs, &e))?;
    for package in list.of(platform) {
        let archive = work.path().join("package");
        let bytes = get(package, &archive, options)?;
        for (file, contents) in unpack(package, &bytes)? {
            let path = libs.join(&file.name);
            fs::write(&path, contents).map_err(|e| write_error(&path, &e))?;
        }
    }
    // A directory that is not complete is in the way of the rename.
    if to.exists() && !complete(to, list, platform) {
        fs::remove_dir_all(to)
            .map_err(|e| Error::new(format!("cannot remove `{}`: {e}", to.display())))?;
    }
    if let Err(e) = fs::rename(&libs, to) {
        // Another command may have put the same libraries there first.
        if !complete(to, list, platform) {
            return Err(Error::new(format!(
                "cannot move Microsoft's libraries to `{}`: {e}",
                to.display()
            )));
        }
    }
    Ok(())
}

/// Downloads `package` through the file `archive`, and returns its bytes once
/// they are the pinned ones.
fn get(
    package: &Package,
    archive: &Path,
    options: &'static [&'static str],
) -> Result<Vec<u8>, Error> {
    let url = &package.url;
    download(url, archive, Origin::Host(options), BY).map_err(|e| {
        Error::new(format!(
            "{e}\nThis is a package of Microsoft that this `cheby` pins. If Microsoft no longer \
             serves it, a newer `cheby` pins another"
        ))
    })?;
    let bytes = fs::read(archive)
        .map_err(|e| Error::new(format!("cannot read `{}`: {e}", archive.display())))?;
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if length == package.size && package.hash.is_of(&bytes) {
        Ok(bytes)
    } else {
        Err(Error::new(format!(
            "what `{url}` serves is not the package that this `cheby` pins ({length} bytes, \
             where {} were expected), so it was not opened",
            package.size
        )))
    }
}

/// The libraries of `package`, unpacked from its `bytes`.
fn unpack<'a>(package: &'a Package, bytes: &[u8]) -> Result<Vec<(&'a LibFile, Vec<u8>)>, Error> {
    let bad = |what: String| Error::new(format!("cannot unpack `{}`: {what}", package.url));
    let entries = zip::entries(bytes).map_err(bad)?;
    let mut out = Vec::new();
    for file in &package.files {
        let entry = entries
            .iter()
            .find(|entry| entry.path == file.path)
            .ok_or_else(|| bad(format!("it holds no `{}`", file.path)))?;
        if entry.size != file.size {
            return Err(bad(format!(
                "`{}` has {} bytes, not {}",
                file.path, entry.size, file.size
            )));
        }
        out.push((file, entry.read().map_err(bad)?));
    }
    Ok(out)
}
