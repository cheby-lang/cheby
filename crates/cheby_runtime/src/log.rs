//! The names that the world lines of a case of a property give the
//! decisions of a log call (D-2029, D-2083). `std::log` has no kernels of
//! its own (D-1614): a log call reads the clock through `time::now_for`,
//! writes its line through `io::write_stderr_for` and sends its record to
//! the logger of `log::capture` through `channel::sys_send_for`, each with
//! the code of the log function that the program called, and the kernels of
//! `std::time`, `std::io` and `std::channel` name their decisions by that
//! code ([`named`]), so a line reads `in log::info` and never
//! `in time::now`, `in io::write_stderr` or `in channel::send` (D-2091).
//! `log::capture` sends its end mark through `channel::sys_send_for` and
//! reads its records back through `channel::sys_receive_for` with a code
//! of its own, [`CAPTURE`], so those lines read `in log::capture`
//! (D-2093).

/// The log functions, by code from 1: `std/log.cheby`'s `in_info` to
/// `in_error_with_lazy`.
const NAMES: [&str; 16] = [
    "log::info",
    "log::info_with",
    "log::info_lazy",
    "log::info_with_lazy",
    "log::debug",
    "log::debug_with",
    "log::debug_lazy",
    "log::debug_with_lazy",
    "log::warn",
    "log::warn_with",
    "log::warn_lazy",
    "log::warn_with_lazy",
    "log::error",
    "log::error_with",
    "log::error_lazy",
    "log::error_with_lazy",
];

/// The code of `log::capture`, `std/log.cheby`'s `in_capture`, with which
/// it sends its end mark and reads its records back (D-2093).
const CAPTURE: i64 = 17;

/// The operation that a world line names for a kernel's decision: the log
/// function of code `caller`, from 1 to 16, `log::capture` for
/// [`CAPTURE`], or `own`, the kernel's own function, for every other code
/// (std's `own_name`, 0).
pub(crate) fn named(caller: i64, own: &'static str) -> &'static str {
    if caller == CAPTURE {
        return "log::capture";
    }
    usize::try_from(caller)
        .ok()
        .and_then(|code| code.checked_sub(1))
        .and_then(|index| NAMES.get(index))
        .copied()
        .unwrap_or(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The codes of `std/log.cheby` name its functions, each `_at` function
    /// passes its own function's code, and the code 0 of `std/time.cheby`,
    /// `own_name`, which `std/io.cheby` passes as a literal, names the
    /// kernel's own function (D-2083), and `deliver` sends a record to
    /// `capture`'s logger with the code (D-2091). The sources are read at run
    /// time, as the other cross-checks of std read them. `capture` sends its
    /// end mark and reads its records with its own code, which names
    /// `log::capture` (D-2093).
    #[test]
    #[cfg_attr(miri, ignore = "reads a file")]
    fn std_passes_the_codes_that_name_the_log_functions() {
        let read = |module: &str| {
            let path = format!("{}/../../std/{module}.cheby", env!("CARGO_MANIFEST_DIR"));
            std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("cannot read {path} ({error})"))
        };
        let code_of = |source: &str, name: &str| -> i64 {
            let head = format!("const {name}: Int = ");
            let code = source
                .lines()
                .find_map(|line| line.strip_prefix(head.as_str()))
                .unwrap_or_else(|| panic!("no `{head}`"));
            code.trim()
                .parse()
                .unwrap_or_else(|error| panic!("`{name}` is {code:?} ({error})"))
        };
        let log = read("log");
        for name in NAMES {
            let function = name.strip_prefix("log::").unwrap();
            let code = code_of(&log, &format!("in_{function}"));
            assert_eq!(named(code, "own"), name, "in_{function} = {code}");
            // The `_at` function that `@std_call_site` puts in place of
            // `name` passes that code, as the last argument of its one call.
            let head = format!("fn {function}_at(");
            let (_, rest) = log
                .split_once(head.as_str())
                .unwrap_or_else(|| panic!("no `{head}` in std/log.cheby"));
            let (body, _) = rest
                .split_once("\n}")
                .unwrap_or_else(|| panic!("`{head}` has no end"));
            assert!(
                body.trim_end().ends_with(&format!(", in_{function})")),
                "`{head}` does not end its call with `in_{function}`:\n{body}"
            );
        }
        assert_eq!(named(code_of(&read("time"), "own_name"), "own"), "own");
        assert!(read("io").contains("lift(sys_write_stderr(text, 0))"));
        // The record sent to `capture`'s logger carries the code too
        // (D-2091).
        assert!(log.contains("channel::sys_send_for(sender, Some(entry), caller)"));
        assert!(!log.contains("channel::send(sender, Some(entry))"));
        // `capture`'s own end mark and reads carry its code (D-2093).
        assert_eq!(named(code_of(&log, "in_capture"), "own"), "log::capture");
        assert!(log.contains("channel::sys_send_for(sender, None, in_capture)"));
        assert!(log.contains("channel::sys_receive_for(receiver, in_capture)"));
        assert!(!log.contains("channel::send(sender, None)"));
        assert!(!log.contains("channel::receive(receiver)"));
        assert_eq!(named(0, "own"), "own");
        assert_eq!(named(-1, "own"), "own");
        assert_eq!(named(18, "own"), "own");
    }
}
