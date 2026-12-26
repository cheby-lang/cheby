//! A release on disk whose `cheby` only prints its version, for the tests of
//! `cheby self update` and of the installers (D-2121, D-2122, D-3242).

use std::path::Path;
use std::process::Command;

/// Writes a program to `path` that prints `line`: a shell script, and on
/// Windows, which has no such thing, an executable that `rustc` makes.
///
/// # Errors
///
/// A file that cannot be written, and a `rustc` that is missing or fails.
pub fn write_cheby(path: &Path, line: &str) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(error)?;
    }
    if cfg!(windows) {
        let source = path.with_extension("rs");
        std::fs::write(&source, format!("fn main() {{ println!({line:?}); }}\n")).map_err(error)?;
        let out = Command::new("rustc")
            .args(["--crate-name", "cheby", "-Cdebuginfo=0", "-o"])
            .args([path, &source])
            .output()
            .map_err(|e| format!("cannot run rustc: {e}"))?;
        std::fs::remove_file(&source).map_err(error)?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
    } else {
        std::fs::write(path, format!("#!/bin/sh\necho '{line}'\n")).map_err(error)?;
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .map_err(error)?;
    }
    Ok(())
}

/// The `file:` URL of the directory `dir`, for `curl`.
#[must_use]
pub fn file_url(dir: &Path) -> String {
    let path = dir.display().to_string().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}
