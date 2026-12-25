//! Microsoft's C compiler for a package's C code on Windows (D-3166):
//! `clang-cl`, or else `cl`, from `PATH`, with its own headers (D-2477).
//!
//! - A source becomes one object that serves executables and the shared
//!   library alike, as elsewhere (D-942): [`COMPILE_FLAGS`] hold `/MT` and
//!   `/Zl`, so it calls the C runtime by plain names and asks for no library
//!   (D-3161). No path of the machine reaches it: `cl` writes the object's
//!   own path into it, so the object's directory is mapped too.
//! - The files a compile read come from `/sourceDependencies` of `cl`, a
//!   JSON file, and from the make file of `clang-cl`.
//! - The shared library is a DLL ([`crate::shlib::link_shared`]) against the C runtime's
//!   DLL, which `cheby` uses too, so memory that C code allocates can be
//!   freed by a function that a package binds from the process. A DLL
//!   exports what a list names: every name the C objects define, and of the
//!   `libraries` the names that the program binds ([`bound_in`]), since
//!   Windows looks a name up in one DLL and never in those behind it.
//! - The `libraries` are files `<name>.lib` or `lib<name>.lib` in the
//!   directories of `LIB` ([`library_files`]), the variable of a Visual
//!   Studio prompt. `c` and `m` name the C runtime, which is linked always.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cc::CompileJob;

/// The compilers, in the order they are looked for in `PATH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    ClangCl,
    Cl,
}

impl Tool {
    pub const ALL: [Self; 2] = [Self::ClangCl, Self::Cl];

    /// The command's name, as messages have it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ClangCl => "clang-cl",
            Self::Cl => "cl",
        }
    }

    /// The tool of the program at `path`.
    #[must_use]
    pub fn of(path: &Path) -> Self {
        let clang = path
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case(Self::ClangCl.name()));
        if clang { Self::ClangCl } else { Self::Cl }
    }
}

/// The flags of every compile: C17 as `cc` has it by default, UTF-8 sources,
/// and nothing that differs between two compiles of one source.
pub const COMPILE_FLAGS: [&str; 9] = [
    "/nologo", "/c", "/TC", "/std:c17", "/utf-8", "/O2", "/MT", "/Zl", "/Brepro",
];

/// The variables that hold options of the tools.
pub const REMOVED_VARS: [&str; 4] = ["CL", "_CL_", "LINK", "_LINK_"];

/// The flags of a DLL's link.
pub const DLL_FLAGS: [&str; 6] = [
    "/dll",
    "/Brepro",
    "/nodefaultlib",
    "/noimplib",
    "/noexp",
    "/incremental:no",
];

/// The libraries of a DLL's link: the C runtime's DLLs, the system's, and
/// the old names of C functions, such as `strdup`.
pub const DLL_LIBRARIES: [&str; 5] = [
    "msvcrt.lib",
    "vcruntime.lib",
    "ucrt.lib",
    "kernel32.lib",
    "oldnames.lib",
];

/// The compiler: the first of [`Tool::ALL`] that a directory of `path`, a
/// value of `PATH`, holds.
#[must_use]
pub fn find(path: &std::ffi::OsStr) -> Option<PathBuf> {
    Tool::ALL.into_iter().find_map(|tool| {
        let file = format!("{}.exe", tool.name());
        std::env::split_paths(path)
            .map(|dir| dir.join(&file))
            .find(|candidate| candidate.is_file())
    })
}

/// The command that prints the version of the compiler at `path`. `cl` has
/// no flag for it, and prints it on standard error when it has nothing to
/// do.
#[must_use]
pub fn version_command(path: &Path) -> Command {
    let mut cmd = command(path);
    if Tool::of(path) == Tool::ClangCl {
        cmd.arg("--version");
    }
    cmd
}

/// `program` without the variables that would add options to it.
fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    for var in REMOVED_VARS {
        cmd.env_remove(var);
    }
    cmd
}

/// `prefix` before the path `path` in one argument.
fn with_path(prefix: &str, path: &Path, suffix: &str) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(path);
    arg.push(suffix);
    arg
}

/// The compile of `job` with the compiler at `compiler` into `object`, with
/// the files it read listed in `dependencies`.
#[must_use]
pub fn compile_command(
    compiler: &Path,
    job: &CompileJob<'_>,
    object: &Path,
    dependencies: &Path,
) -> Command {
    let mut cmd = command(compiler);
    cmd.current_dir(job.root).args(COMPILE_FLAGS);
    match Tool::of(compiler) {
        Tool::ClangCl => {
            for (from, to) in [(job.root, "=."), (job.header_dir, "=cheby")] {
                cmd.arg(with_path("/clang:-ffile-prefix-map=", from, to));
            }
            cmd.args(["/clang:-MD", "/clang:-MF"])
                .arg(with_path("/clang:", dependencies, ""));
        }
        Tool::Cl => {
            let own = object.parent().unwrap_or(object);
            cmd.arg("/experimental:deterministic");
            for (from, to) in [
                (own, "=object"),
                (job.root, "=."),
                (job.header_dir, "=cheby"),
            ] {
                cmd.arg(with_path("/pathmap:", from, to));
            }
            cmd.arg("/sourceDependencies").arg(dependencies);
        }
    }
    cmd.arg(with_path("/I", job.header_dir, ""))
        .arg(with_path("/Fo", object, ""))
        .arg(job.source);
    cmd
}

/// The files that a compile read, from the file it wrote: JSON of `cl`, or
/// rules of make.
#[must_use]
pub fn dependencies(compiler: &Path, text: &str) -> Vec<String> {
    match Tool::of(compiler) {
        Tool::ClangCl => crate::cc::parse_depfile(text),
        Tool::Cl => source_dependencies(text),
    }
}

/// The paths in `/sourceDependencies`' JSON: the source, `Source`, and the
/// headers, `Includes`. The file has no other string that is an absolute
/// path, so every such string is one, whatever its key.
fn source_dependencies(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = json.trim_start_matches('\u{feff}').chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut text = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('u') => {
                        let digits: String = chars.by_ref().take(4).collect();
                        let code = u32::from_str_radix(&digits, 16).unwrap_or(0xfffd);
                        text.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                    }
                    Some(escaped) => text.push(escaped),
                    None => break,
                },
                c => text.push(c),
            }
        }
        let rest = text.get(1..3);
        if rest == Some(":\\") || rest == Some(":/") || text.starts_with("\\\\") {
            out.push(text);
        }
    }
    out
}

/// Checks that the object `bytes` of `source` is for this platform: `cl` of
/// another prompt of Visual Studio makes code for another.
///
/// # Errors
///
/// The message that names both architectures.
pub fn check_machine(source: &str, bytes: &[u8]) -> Result<(), String> {
    use object::{Architecture, Object as _};
    let wanted = if cfg!(target_arch = "aarch64") {
        Architecture::Aarch64
    } else {
        Architecture::X86_64
    };
    match object::File::parse(bytes) {
        Ok(file) if file.architecture() != wanted => Err(format!(
            "the C compiler made code for {:?} of `{source}`, and this `cheby` needs {wanted:?}: \
             open the Visual Studio prompt of that architecture",
            file.architecture()
        )),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("the object of `{source}` cannot be read: {e}")),
    }
}

/// `path` as the system spells it: `cl` gives paths in small letters, and a
/// directory may have a short name. A path that is not there stays.
#[must_use]
pub fn real_path(path: &Path) -> PathBuf {
    let Ok(real) = std::fs::canonicalize(path) else {
        return path.to_owned();
    };
    let plain = real
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|text| !text.starts_with("UNC\\"))
        .map(PathBuf::from);
    plain.unwrap_or(real)
}

/// The files of a package's `libraries` in the directories of `dirs`, a
/// value of `LIB` (module documentation), in their order.
///
/// # Errors
///
/// The message for a library that no directory has.
pub fn library_files(libraries: &[String], dirs: &std::ffi::OsStr) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for name in libraries {
        if matches!(name.as_str(), "c" | "m") {
            continue;
        }
        let files = [format!("{name}.lib"), format!("lib{name}.lib")];
        let found = std::env::split_paths(dirs)
            .filter(|dir| dir.is_absolute())
            .flat_map(|dir| files.iter().map(move |file| dir.join(file)))
            .find(|file| file.is_file());
        out.push(found.ok_or_else(|| {
            format!(
                "cannot find the library `{name}` of `[native]`: no directory in the variable LIB \
                 has `{name}.lib` or `lib{name}.lib`"
            )
        })?);
    }
    Ok(out)
}

/// The value of `LIB`, empty when it is not set.
#[must_use]
pub fn lib_dirs() -> OsString {
    std::env::var_os("LIB").unwrap_or_default()
}

/// Which of `bound`, the names that a program's `@external`s bind, the
/// libraries at `files` define, by the index that each library has: sorted.
///
/// # Errors
///
/// The message for a library that cannot be read.
pub fn bound_in(files: &[PathBuf], bound: &BTreeSet<String>) -> Result<Vec<String>, String> {
    use object::read::archive::ArchiveFile;
    let mut out = BTreeSet::new();
    for path in files {
        let unreadable = |message: &dyn std::fmt::Display| {
            format!("cannot read the library `{}`: {message}", path.display())
        };
        let bytes = std::fs::read(path).map_err(|e| unreadable(&e))?;
        let archive = ArchiveFile::parse(&*bytes).map_err(|e| unreadable(&e))?;
        let Some(index) = archive.symbols().map_err(|e| unreadable(&e))? else {
            return Err(unreadable(&"it has no index of names"));
        };
        for symbol in index {
            let symbol = symbol.map_err(|e| unreadable(&e))?;
            if let Ok(name) = std::str::from_utf8(symbol.name())
                && bound.contains(name)
            {
                out.insert(name.to_owned());
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// A module-definition file that exports `names`, each with whether it is
/// data.
#[must_use]
pub fn exports_file(names: &std::collections::BTreeMap<String, bool>) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("EXPORTS\n");
    for (name, data) in names {
        let _ = writeln!(out, "  {name}{}", if *data { " DATA" } else { "" });
    }
    out
}

/// The link of the DLL `output` in the directory `dir` from the files
/// `inputs` there and `libraries`, exporting what the file `exports` lists.
/// `cl`'s linker stands beside it: `link` in `PATH` may be another program,
/// such as Git's.
#[must_use]
pub fn dll_command(
    compiler: &Path,
    dir: &Path,
    inputs: &[String],
    libraries: &[PathBuf],
    exports: &str,
    output: &str,
) -> Command {
    let mut cmd = match Tool::of(compiler) {
        Tool::ClangCl => {
            let mut cmd = command(compiler);
            cmd.args(["/nologo", "/LD"]).args(inputs).arg("/link");
            cmd
        }
        Tool::Cl => {
            let mut cmd = command(&compiler.with_file_name("link.exe"));
            cmd.arg("/nologo").args(inputs);
            cmd
        }
    };
    cmd.current_dir(dir)
        .args(DLL_FLAGS)
        .arg(format!("/def:{exports}"))
        .arg(format!("/out:{output}"))
        .args(libraries)
        .args(DLL_LIBRARIES);
    cmd
}
