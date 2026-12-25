//! What the harnesses leave out on a platform.
//!
//! Until `cheby build` works on Windows (D-935), the conformance harness's
//! `@aot` trials and the UI tests with `// @command: build` are ignored
//! there ([`executable_skip_reason`]), and until `[native]` does (D-1202),
//! every trial of a package with such code ([`waits_for_native`]). An
//! ignored trial is reported as ignored, never as passed.

use std::path::Path;

/// Why trials that build or run an executable, the conformance harness's
/// `@aot` trials and the UI tests with `// @command: build`, are skipped
/// on this platform, or `None` where they run (D-935).
#[must_use]
pub const fn executable_skip_reason() -> Option<&'static str> {
    if cfg!(windows) {
        Some("executables on Windows are M6 (D-935)")
    } else {
        None
    }
}

/// Whether trials that build or run an executable are skipped here
/// (D-935).
#[must_use]
pub const fn executables_skipped() -> bool {
    executable_skip_reason().is_some()
}

/// Whether the package at `dir` has `[native]` code, its own or that of a
/// git dependency, and this platform compiles none yet (D-1202).
#[must_use]
pub fn waits_for_native(dir: &Path) -> bool {
    cfg!(windows)
        && (dir.join("cheby.lock").is_file()
            || std::fs::read_to_string(dir.join("cheby.toml"))
                .is_ok_and(|manifest| manifest.lines().any(|line| line.trim() == "[native]")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_are_built_except_on_windows() {
        assert_eq!(executables_skipped(), cfg!(windows));
    }

    #[test]
    fn native_code_is_found() {
        let examples = crate::repo_root().join("docs/examples");
        assert_eq!(
            waits_for_native(&examples.join("020_ffi_handle")),
            cfg!(windows)
        );
        assert!(!waits_for_native(&examples.join("003_fizzbuzz")));
    }
}
