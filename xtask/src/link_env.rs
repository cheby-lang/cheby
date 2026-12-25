//! What `cheby build` needs on Windows and a development build of `cheby`
//! does not hold (D-3165): the `lld` of the Rust toolchain through
//! `CHEBY_LLD`, and the libraries of Microsoft that `cargo xtask
//! windows-libs` fetched through `CHEBY_WINDOWS_LIBS`. The commands that
//! run `cheby build` set both, unless the caller has. A build without the
//! libraries fails and says how to get them; no test is skipped (D-929).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use cheby_driver::windows_libs::{self as libs, Arch, List};

/// The variables that a command in `root` sets for the builds it runs:
/// none on another host than Windows.
pub(crate) fn variables(root: &Path) -> Vec<(&'static str, PathBuf)> {
    let Some(arch) = Arch::host() else {
        return Vec::new();
    };
    let unset = |name: &str| std::env::var_os(name).is_none_or(|value| value.is_empty());
    let mut out = Vec::new();
    if unset(cheby_link::linker::LLD_VAR)
        && let Ok(lld) = rust_lld()
    {
        out.push((cheby_link::linker::LLD_VAR, lld));
    }
    let dir = root.join("target").join("windows-libs");
    if unset(libs::LIBS_VAR) {
        let here = List::parse(libs::PINNED).is_ok_and(|list| {
            libs::accepted(&dir, &list.terms) && libs::kept(&list, arch, &dir).is_some()
        });
        if here {
            out.push((libs::LIBS_VAR, dir));
        } else {
            eprintln!(
                "xtask: `{}` does not hold Microsoft's libraries, which `cheby build` links on \
                 Windows; `cargo xtask windows-libs --pinned` fetches them, once you have \
                 accepted Microsoft's terms",
                dir.display()
            );
        }
    }
    out.extend(compiler(root));
    out
}

/// What the tests of C code need, where no Visual Studio prompt is open
/// (D-3166): the variables of one, when `PATH` has no compiler or `LIB` is
/// not set. `LIB` gets the directory of [`sqlite`] too.
fn compiler(root: &Path) -> Vec<(&'static str, PathBuf)> {
    let value = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let mut out: Vec<(&'static str, PathBuf)> = Vec::new();
    let here = value("PATH").is_some_and(|path| cheby_link::msvc::find(&path).is_some());
    if !here || value("LIB").is_none() {
        let Some(tool) = find_msvc_tools::find_tool(std::env::consts::ARCH, "cl.exe") else {
            eprintln!("xtask: Visual Studio was not found, which the tests of C code need");
            return out;
        };
        for name in ["INCLUDE", "LIB", "PATH"] {
            if let Some((_, value)) = tool.env().into_iter().find(|(key, _)| key == name) {
                out.push((name, PathBuf::from(value)));
            }
        }
    }
    let lib = out
        .iter()
        .find(|(name, _)| *name == "LIB")
        .map(|(_, value)| value.clone().into_os_string())
        .or_else(|| value("LIB"))
        .unwrap_or_default();
    if let Some(dir) = sqlite(root, &lib) {
        let mut dirs = dir.into_os_string();
        dirs.push(";");
        dirs.push(lib);
        out.retain(|(name, _)| *name != "LIB");
        out.push(("LIB", PathBuf::from(dirs)));
    }
    out
}

/// A directory with Windows's own SQLite as `sqlite3.lib`, the name that
/// example 030's dependency links it by (D-1889): the SDK's
/// `winsqlite3.lib` from a directory of `lib`, copied.
fn sqlite(root: &Path, lib: &std::ffi::OsStr) -> Option<PathBuf> {
    let sdk = std::env::split_paths(lib)
        .map(|dir| dir.join("winsqlite3.lib"))
        .find(|file| file.is_file())?;
    let dir = root.join("target").join("native-libs");
    let copy = dir.join("sqlite3.lib");
    if !copy.is_file() {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::copy(sdk, &copy).ok()?;
    }
    Some(dir)
}

/// [`variables`] of the workspace, found once per command.
pub(crate) fn of_run() -> &'static [(&'static str, PathBuf)] {
    static FOUND: OnceLock<Vec<(&'static str, PathBuf)>> = OnceLock::new();
    FOUND.get_or_init(|| {
        variables(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap_or_else(|| Path::new("")),
        )
    })
}

/// The Rust toolchain's `rust-lld`.
pub(crate) fn rust_lld() -> Result<PathBuf, String> {
    let out = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    let libdir = String::from_utf8_lossy(&out.stdout);
    let name = format!("rust-lld{}", std::env::consts::EXE_SUFFIX);
    Path::new(libdir.trim())
        .parent()
        .map(|dir| dir.join("bin").join(name))
        .filter(|path| path.is_file())
        .ok_or_else(|| "the Rust toolchain has no rust-lld: name an lld with --lld".to_owned())
}
