//! What the harnesses leave out on a platform.
//!
//! Until `[native]` works on Windows (D-1202), every trial of a package
//! with such code is ignored there ([`waits_for_native`]). An ignored trial
//! is reported as ignored, never as passed.

use std::path::Path;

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
    fn native_code_is_found() {
        let examples = crate::repo_root().join("docs/examples");
        assert_eq!(
            waits_for_native(&examples.join("020_ffi_handle")),
            cfg!(windows)
        );
        assert!(!waits_for_native(&examples.join("003_fizzbuzz")));
    }
}
