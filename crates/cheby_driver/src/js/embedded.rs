//! The hand-written JS files that `cheby` carries (D-2255): the runtime
//! under `runtime-js/` and std's kernels under `std/`. A path names the
//! file in the repository and in a build's output alike, so the relative
//! imports between these files hold in both.

include!(concat!(env!("OUT_DIR"), "/js_files.rs"));

/// The text of the embedded file at `path`, such as `std/list.mjs`.
pub(crate) fn find(path: &str) -> Option<&'static str> {
    let at = JS_FILES.binary_search_by(|(p, _)| (*p).cmp(path)).ok()?;
    JS_FILES.get(at).map(|&(_, text)| text)
}

#[cfg(test)]
mod tests {
    use super::{JS_FILES, find};

    #[test]
    fn the_runtime_and_the_kernels_are_embedded() {
        assert!(find("runtime-js/rt.mjs").is_some());
        assert!(find("runtime-js/tests/rt.test.mjs").is_none());
        assert!(find("std/none.mjs").is_none());
        assert!(JS_FILES.is_sorted_by(|a, b| a.0 < b.0));
    }
}
