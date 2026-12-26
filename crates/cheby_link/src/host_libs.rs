//! The system's own libraries, for a link with C code (D-2477, D-3181): the
//! package's C objects were compiled against the headers of this system,
//! so they may import any name of its C library, and the package's
//! `libraries` are this system's.
//!
//! `lld` searches no directory by itself on Linux, so [`HostLibs::find`]
//! asks the C compiler, `cc` from `PATH`, which links nothing:
//!
//! - `cc -print-search-dirs` names the directories of libraries, which GCC
//!   and Clang both print. The directories of `LIBRARY_PATH` come before
//!   them, as both compilers have it, and on Linux those that GNU ld
//!   searches by itself come after them, `/usr/local/lib` among them.
//! - `cc -print-libgcc-file-name` names the archive of the functions that
//!   compiled C calls for what the processor has no instruction for:
//!   `libgcc.a`, or `compiler-rt`'s.
//! - On macOS the libraries are the text stubs of the SDK that `SDKROOT`
//!   names, or else `xcrun --show-sdk-path`, as the `cc` of Xcode has it.
//!
//! On Windows `LIB` names the directories ([`crate::msvc`], D-3166).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::link::{CC, REMOVED_VARS};
use crate::native_libs;

/// Where the libraries of this system are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostLibs {
    /// The directories of libraries, in the order they are searched.
    pub dirs: Vec<PathBuf>,
    /// The compiler's own archive of functions, if it has one.
    pub builtins: Option<PathBuf>,
    /// The SDK, on macOS.
    pub sdk: Option<PathBuf>,
}

/// The directories that GNU ld searches by itself on Linux, after those of
/// its command line. `{arch}` stands for the architecture.
const LINUX_DIRS: [&str; 9] = [
    "/usr/local/lib/{arch}-linux-gnu",
    "/lib/{arch}-linux-gnu",
    "/usr/lib/{arch}-linux-gnu",
    "/usr/local/lib64",
    "/lib64",
    "/usr/lib64",
    "/usr/local/lib",
    "/lib",
    "/usr/lib",
];

impl HostLibs {
    /// Asks the C compiler (module documentation).
    ///
    /// # Errors
    ///
    /// The message for a `cc` or `xcrun` that cannot be run or fails.
    pub fn find() -> Result<Self, String> {
        let search = output(CC, &["-print-search-dirs"])?;
        let builtins = output(CC, &["-print-libgcc-file-name"]).unwrap_or_default();
        let mut found = Self {
            dirs: search_dirs(&search, std::env::var_os("LIBRARY_PATH").as_deref()),
            builtins: Some(PathBuf::from(builtins.trim())).filter(|p| p.is_absolute()),
            sdk: None,
        };
        if cfg!(target_os = "macos") {
            found.sdk = Some(sdk()?);
        } else {
            found.dirs.extend(
                LINUX_DIRS
                    .iter()
                    .map(|dir| PathBuf::from(dir.replace("{arch}", std::env::consts::ARCH))),
            );
        }
        found.dirs = existing(&found.dirs);
        found.builtins = found.builtins.filter(|path| path.is_file());
        Ok(found)
    }

    /// What the line of an ELF link takes after its objects: the
    /// directories, `libraries`, which stay a dependency even when nothing
    /// names a function of theirs, then the system's libraries of D-1113's
    /// list and the compiler's functions, each only if the link uses it.
    #[must_use]
    pub fn elf_args(&self, libraries: &[String]) -> Vec<OsString> {
        let mut args = self.dir_args();
        args.push("--no-as-needed".into());
        args.extend(libraries.iter().map(|name| format!("-l{name}").into()));
        args.push("--as-needed".into());
        args.extend(native_libs::link_args().into_iter().map(OsString::from));
        args.extend(self.builtins.iter().map(OsString::from));
        args
    }

    /// What the line of a Mach-O link takes after its objects, as
    /// [`HostLibs::elf_args`]: `-needed-l` keeps a library that
    /// `-dead_strip_dylibs` would drop.
    #[must_use]
    pub fn macho_args(&self, libraries: &[String]) -> Vec<OsString> {
        let mut args = Vec::new();
        if let Some(sdk) = &self.sdk {
            args.extend(["-syslibroot".into(), sdk.into()]);
        }
        args.extend(self.dir_args());
        args.extend(
            libraries
                .iter()
                .map(|name| format!("-needed-l{name}").into()),
        );
        args.extend(["-liconv".into(), "-lSystem".into()]);
        args.extend(self.builtins.iter().map(OsString::from));
        args
    }

    fn dir_args(&self) -> Vec<OsString> {
        self.dirs
            .iter()
            .map(|dir| {
                let mut arg = OsString::from("-L");
                arg.push(dir);
                arg
            })
            .collect()
    }
}

/// The directories of `library_path`, a value of `LIBRARY_PATH`, then those
/// of the line `libraries: =<dir>:<dir>…` in `text`, what `cc
/// -print-search-dirs` prints. Relative ones are left out.
#[must_use]
pub fn search_dirs(text: &str, library_path: Option<&OsStr>) -> Vec<PathBuf> {
    let printed = text
        .lines()
        .find_map(|line| line.strip_prefix("libraries: "))
        .map_or("", |dirs| dirs.strip_prefix('=').unwrap_or(dirs));
    std::env::split_paths(library_path.unwrap_or_default())
        .chain(std::env::split_paths(printed))
        .filter(|dir| dir.is_absolute())
        .collect()
}

/// The directories of `dirs` that exist, each once, by its real path: GCC
/// names one directory in several ways, with `..` in most.
fn existing(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if let Ok(real) = std::fs::canonicalize(dir)
            && real.is_dir()
            && !out.contains(&real)
        {
            out.push(real);
        }
    }
    out
}

/// The SDK of macOS (module documentation).
fn sdk() -> Result<PathBuf, String> {
    let named = std::env::var_os("SDKROOT").map(PathBuf::from);
    if let Some(sdk) = named.filter(|sdk| sdk.is_absolute() && sdk.is_dir()) {
        return Ok(sdk);
    }
    let path = output("xcrun", &["--sdk", "macosx", "--show-sdk-path"])?;
    Ok(Path::new(path.trim()).to_owned())
}

/// The standard output of `program`, found in `PATH`, with `args`.
fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    for var in REMOVED_VARS {
        cmd.env_remove(var);
    }
    // GCC translates the names of what it prints.
    let output = cmd
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .map_err(|e| format!("`{program}` could not be run from PATH: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`{program} {}` failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
