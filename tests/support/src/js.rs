//! The `@js` trials (D-2286): every example and every UI run test also runs
//! on a JavaScript host, with the goldens of native, which are the guarantee
//! that a program computes the same on every target (D-232).
//!
//! The host is `node`, or the one that `CHEBY_JS_HOST` names, `node` or
//! `bun` ([`JsHost::from_env`]). A trial runs `cheby run --target js` or
//! `cheby test --target js` with that host. Without the variable the trials are
//! ignored, with a note, on a machine that has no `node`. With it a missing
//! host is an error of the harness, so a CI job that asks for a host cannot
//! pass without it.
//!
//! The trial's milestone is M4, or the test's own when that is later
//! ([`milestone`]). It is never blessed. A test that shows a documented
//! difference between the targets (§12.4) says so with its reason, a UI test
//! with `// @native-only` and an example with `native-only` in its
//! `test.toml`, and has no `@js` trial.

use std::ffi::OsStr;
use std::path::Path;

use crate::milestone::Milestone;

/// What the trial's name adds to the test's.
pub const SUFFIX: &str = "@js";

/// The milestone from which programs also run on JS.
pub const FIRST_MILESTONE: Milestone = Milestone::M4;

/// The variable that chooses the host.
pub const HOST_ENV: &str = "CHEBY_JS_HOST";

/// A JavaScript host of `cheby run` (D-2260).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsHost {
    Node,
    Bun,
}

impl JsHost {
    /// The host's command, and the value of `--host`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Bun => "bun",
        }
    }

    /// The host of this run's trials, or why there is none.
    ///
    /// # Errors
    ///
    /// Returns a message when `CHEBY_JS_HOST` is not a host, or names one that
    /// is not on `PATH`.
    pub fn from_env() -> Result<Result<Self, String>, String> {
        let wanted = std::env::var_os(HOST_ENV);
        let path = std::env::var_os("PATH").unwrap_or_default();
        choose(wanted.as_deref(), |name| is_on_path(&path, name))
    }

    /// The flags that make `cheby run` or `cheby test` use the host.
    #[must_use]
    pub const fn flags(self) -> [&'static str; 4] {
        ["--target", "js", "--host", self.name()]
    }
}

/// [`JsHost::from_env`] of the variable's value.
fn choose(
    wanted: Option<&OsStr>,
    is_there: impl Fn(&str) -> bool,
) -> Result<Result<JsHost, String>, String> {
    let host = match wanted.map(OsStr::to_str) {
        None => {
            let host = JsHost::Node;
            return Ok(if is_there(host.name()) {
                Ok(host)
            } else {
                Err(format!("`{}` is not on `PATH`", host.name()))
            });
        }
        Some(Some("node")) => JsHost::Node,
        Some(Some("bun")) => JsHost::Bun,
        Some(_) => return Err(format!("`{HOST_ENV}` is `node` or `bun`")),
    };
    if is_there(host.name()) {
        Ok(Ok(host))
    } else {
        Err(format!(
            "`{HOST_ENV}` is `{0}`, and `{0}` is not on `PATH`",
            host.name()
        ))
    }
}

/// Whether a directory of `path` holds the command `name`.
fn is_on_path(path: &OsStr, name: &str) -> bool {
    std::env::split_paths(path).any(|dir| {
        let file = |name: &str| Path::is_file(&dir.join(name));
        file(name) || (cfg!(windows) && file(&format!("{name}.exe")))
    })
}

/// The trial's name: `<test>@js`.
#[must_use]
pub fn trial_name(test: &str) -> String {
    format!("{test}{SUFFIX}")
}

/// The trial's milestone: M4 for a test of M4 or earlier, and the test's own
/// otherwise.
#[must_use]
pub fn milestone(test: Milestone) -> Milestone {
    test.max(FIRST_MILESTONE)
}

/// `text` without what differs between the targets by rule, so that the
/// output of a JS run and the golden of native compare equal:
///
/// - The lines of a backtrace. On JS they are the host's own stack, whose
///   form is not specified (D-2280). The line `backtrace:` stays.
/// - The target that the token of a failing case names when the case holds
///   choices of its world (D-2062). A token of `js` becomes that of `native`.
#[must_use]
pub fn without_differences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_backtrace = false;
    for line in text.split_inclusive('\n') {
        in_backtrace = in_backtrace && is_frame(line);
        if in_backtrace {
            continue;
        }
        in_backtrace = line.trim_end() == "backtrace:";
        match line.split_once(TOKEN) {
            Some((before, token)) => {
                out.push_str(before);
                out.push_str(TOKEN);
                out.push_str(&native_token(token));
            }
            None => out.push_str(line),
        }
    }
    out
}

/// What stands before a token in a property's report.
const TOKEN: &str = "replay: ";

/// Whether `line` is one of a backtrace's: `  in f at …` and the notes
/// `  <…>` and `  (…)` of native, or `    at f (…)` of a host.
fn is_frame(line: &str) -> bool {
    line.strip_prefix("  ").is_some_and(|rest| {
        let rest = rest.trim_start();
        ["in ", "at ", "<", "("].iter().any(|s| rest.starts_with(s))
    })
}

/// The token with `native` in place of `js`. Its first two bytes are the
/// version, 1, and the target, 1 for `native` and 2 for `js`, so the target is
/// in the third character of its base64.
fn native_token(token: &str) -> String {
    let mut chars = token.chars();
    let start: String = chars.by_ref().take(2).collect();
    let target = chars.next().map(|c| match (start.as_str(), c) {
        ("AQ", 'I') => 'E',
        ("AQ", 'J') => 'F',
        ("AQ", 'K') => 'G',
        ("AQ", 'L') => 'H',
        _ => c,
    });
    start.chars().chain(target).chain(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backtrace_and_a_tokens_target_do_not_count() {
        let native = "panicked at a.cheby:1:1:\nno\nbacktrace:\n  in a::b at a.cheby:1:1\n  \
                      (2 more frames)\nseed: 0  replay: AQEH7JDp\nend\n";
        let js = "panicked at a.cheby:1:1:\nno\nbacktrace:\n    at new $Panic (rt.mjs:1:2)\n    \
                  at a$b (a.mjs:3:4)\nseed: 0  replay: AQIH7JDp\nend\n";
        assert_eq!(without_differences(native), without_differences(js));
        // Only a target is translated, and only what follows `backtrace:` goes.
        let plain = "seed: 0  replay: AQAC_9X3\n  in a::b\n";
        assert_eq!(without_differences(plain), plain);
    }

    #[test]
    fn node_is_the_host_without_the_variable() {
        assert_eq!(choose(None, |_| true), Ok(Ok(JsHost::Node)));
        let missing = choose(None, |name| name == "bun").unwrap();
        assert_eq!(missing, Err("`node` is not on `PATH`".to_owned()));
    }

    #[test]
    fn a_host_that_the_variable_names_must_be_there() {
        let bun = Some(OsStr::new("bun"));
        assert_eq!(choose(bun, |_| true), Ok(Ok(JsHost::Bun)));
        let missing = choose(bun, |name| name == "node").unwrap_err();
        assert!(missing.contains("`bun` is not on `PATH`"), "{missing}");
        assert!(choose(Some(OsStr::new("deno")), |_| true).is_err());
    }

    #[test]
    fn js_names_and_milestones() {
        assert_eq!(trial_name("001_hello_world"), "001_hello_world@js");
        assert_eq!(milestone(Milestone::M1), Milestone::M4);
        assert_eq!(milestone(Milestone::M5), Milestone::M5);
    }
}
