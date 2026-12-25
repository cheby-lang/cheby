//! The debuggers that run executables of `cheby build` in tests (D-2481).
//!
//! CI has GDB and LLDB on Linux, LLDB on macOS and `cdb` on Windows, so a
//! test that finds none there fails (D-3224). On another machine it skips what
//! needs one, with a message.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::process;

/// How long a debugger may take. The first run of `lldb` on a Mac and of
/// `cdb` reads the system's libraries.
pub const TIMEOUT: Duration = Duration::from_secs(300);

/// The `gdb` on `PATH`, with Python, which runs the formatters (D-3218).
///
/// # Panics
///
/// Under `CI`, when there is none.
// @decisions: D-3224
#[must_use]
pub fn gdb() -> Option<PathBuf> {
    present(with_python(
        "gdb",
        &["-batch", "-nx", "-ex", "python print(6 * 7)"],
    ))
}

/// The `lldb` on `PATH`, on a Mac Xcode's or its command-line tools', with
/// Python.
///
/// # Panics
///
/// Under `CI`, when there is none.
// @decisions: D-2926, D-3224
#[must_use]
pub fn lldb() -> Option<PathBuf> {
    present(with_python(
        "lldb",
        &["--no-lldbinit", "--batch", "-o", "script print(6 * 7)"],
    ))
}

/// The `cdb` of the Debugging Tools for Windows, which come with the Windows
/// SDK, for this machine's architecture.
///
/// # Panics
///
/// Under `CI`, when there is none.
// @decisions: D-3224
#[must_use]
pub fn cdb() -> Option<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let kits = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| {
            Path::new(&dir)
                .join("Windows Kits\\10\\Debuggers")
                .join(arch)
        });
    present(
        kits.chain(path_dirs())
            .map(|dir| dir.join("cdb.exe"))
            .find(|cdb| cdb.is_file())
            .ok_or_else(|| {
                format!(
                    "no cdb.exe on this machine: the Debugging Tools for Windows ({arch}) are \
                     neither in `Windows Kits\\10\\Debuggers\\{arch}` nor on PATH"
                )
            }),
    )
}

/// The directories of `PATH`.
fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect())
}

/// The debugger `name` on `PATH` when it runs Python, which `args` ask to
/// print 42, or what is wrong.
fn with_python(name: &str, args: &[&str]) -> Result<PathBuf, String> {
    let tool = path_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| format!("no {name} on PATH"))?;
    let mut cmd = Command::new(&tool);
    cmd.args(args);
    let out = process::run(cmd, None, TIMEOUT)?;
    if out.stdout.lines().any(|line| line == "42") {
        Ok(tool)
    } else {
        Err(format!(
            "{} runs no Python: {}\n{}\n{}",
            tool.display(),
            out.describe_status(),
            out.stdout,
            out.stderr
        ))
    }
}

/// The debugger that was `found`, or `None` with a message, which under `CI`
/// is a panic: a run would otherwise be green with nothing debugged.
fn present(found: Result<PathBuf, String>) -> Option<PathBuf> {
    match found {
        Ok(tool) => Some(tool),
        Err(why) => {
            let ci = std::env::var_os("CI").is_some_and(|v| !v.is_empty() && v != "false");
            assert!(!ci, "{why}");
            eprintln!("skipped: {why}");
            None
        }
    }
}
