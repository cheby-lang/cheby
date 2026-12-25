//! The real path of a file, in the form that people and other programs take.

use std::io;
use std::path::{Path, PathBuf};

/// [`std::fs::canonicalize`], which on Windows returns a path of the form
/// `\\?\C:\…`: this gives `C:\…` when that names the same file, since the
/// long form reads badly in a message, and C compilers, Git and Node refuse
/// it (D-3156).
///
/// # Errors
///
/// As for [`std::fs::canonicalize`].
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` without the `\\?\` of a path on a drive, when the system reads the
/// rest unchanged: it is short enough, and no part of it is a name that
/// Windows gives a meaning of its own, or trims.
#[cfg(windows)]
fn plain(path: PathBuf) -> PathBuf {
    /// The longest path that every program opens without `\\?\`.
    const LONGEST: usize = 259;
    let short = path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .filter(|rest| rest.encode_utf16().count() <= LONGEST)
        .map(PathBuf::from)
        .filter(|short| std::path::absolute(short).is_ok_and(|read| read == *short));
    short.unwrap_or(path)
}

/// `path`: elsewhere it has one form.
#[cfg(not(windows))]
fn plain(path: PathBuf) -> PathBuf {
    path
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::PathBuf;

    use super::plain;

    /// D-3156: only a path that means the same without its prefix loses it.
    // @decisions: D-3156
    #[test]
    fn a_verbatim_path_becomes_plain_when_it_can() {
        let is = |path: &str, expected: &str| {
            assert_eq!(plain(PathBuf::from(path)).as_os_str(), expected, "{path}");
        };
        is(r"\\?\C:\a b\main.cheby", r"C:\a b\main.cheby");
        is(r"C:\a", r"C:\a");
        for kept in [
            r"\\?\C:\a.\b",
            r"\\?\C:\a\b ",
            r"\\?\UNC\server\share\a",
            r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\a",
        ] {
            is(kept, kept);
        }
        let long = format!(r"\\?\C:\{}", "a\\".repeat(140));
        is(&long, &long);
    }
}
