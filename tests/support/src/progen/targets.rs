//! The differential of the targets: a program gives on JavaScript what it
//! gives on `native` (D-232), in a development build and in a release build.
//!
//! Each profile is compared with itself. The optimizer may use a value for the
//! last time earlier than a development build does, so the two profiles can
//! release a handle at different moments, on every target.
//!
//! One difference is allowed, the one of §12.4 that a generated program can
//! reach: an `Int` holds 53 bits on `js` (D-037), so a program may panic there
//! with `integer overflow` where `native` goes on. Up to the panic it must
//! have printed the same, and what comes after it is not compared.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::diff::{DiffError, DiffErrorKind, command, compare, error, run};
use crate::js::JsHost;
use crate::process::RunOutput;

/// How [`between_targets`] runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetOptions {
    pub host: JsHost,
    /// The limit of each `cheby` command.
    pub timeout: Duration,
    /// The `CHEBY_CACHE` of every `cheby`, such as the path of the
    /// [`super::shared_cache`] that the caller holds.
    pub cache: PathBuf,
}

/// The runs that agreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetReport {
    /// The lines that the development build printed on `native`.
    pub lines: usize,
    /// The profiles in which an `Int` left its range on `js`.
    pub left_range: usize,
}

/// Runs the package in `dir` on `native` and on `js`, as a development build
/// and as a release build, and compares standard output, standard error and
/// the exit status of the two targets.
///
/// # Errors
///
/// A [`DiffError`] whose kind says what failed.
pub fn between_targets(
    cheby: &Path,
    dir: &Path,
    options: &TargetOptions,
) -> Result<TargetReport, DiffError> {
    let mut report = TargetReport {
        lines: 0,
        left_range: 0,
    };
    for release in [false, true] {
        let (native_name, js_name) = if release {
            ("native --release", "js --release")
        } else {
            ("native", "js")
        };
        let of = |flags: &[&str], name: &str| {
            let mut cmd = command(cheby, dir, "run", &options.cache);
            cmd.env("CHEBY_RT_POISON", "1").args(flags);
            if release {
                cmd.arg("--release");
            }
            run(cmd, options.timeout, &format!("the run of {name}"))
        };
        let native = of(&[], native_name)?;
        // A program that does not check ends with 1, and no generated one
        // does that by itself.
        if native.status == Some(1) {
            return Err(error(
                DiffErrorKind::NotChecked,
                format!("the run of {native_name} ended with 1:\n{}", native.stderr),
            ));
        }
        let js = of(&options.host.flags(), js_name)?;
        if leaves_range(&native, &js) {
            report.left_range = report.left_range.saturating_add(1);
        } else {
            compare(native_name, &native, js_name, &js)?;
        }
        if !release {
            report.lines = native.stdout.lines().count();
        }
    }
    Ok(report)
}

/// Whether the runs are equal until an `Int` left ±(2^53 - 1) on `js`: their
/// first difference is a line of `js` that reports an overflow, or the end of
/// its output with such a report on standard error. A program of
/// [`super::generate`] catches the panics of its functions and prints them.
fn leaves_range(native: &RunOutput, js: &RunOutput) -> bool {
    const OVERFLOW: &str = "integer overflow";
    let mut ours = native.stdout.lines();
    let mut theirs = js.stdout.lines();
    loop {
        match (ours.next(), theirs.next()) {
            (Some(a), Some(b)) if a == b => {}
            (_, Some(line)) => return line.contains(OVERFLOW),
            (_, None) => {
                let reports = |out: &RunOutput| out.stderr.lines().any(|line| line == OVERFLOW);
                return js.status == Some(101) && reports(js) && !reports(native);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::leaves_range;
    use crate::process::RunOutput;

    fn output(status: i32, stdout: &str, stderr: &str) -> RunOutput {
        RunOutput {
            status: Some(status),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            timed_out: false,
        }
    }

    #[test]
    fn progen_only_an_overflow_of_js_alone_is_allowed() {
        let native = output(0, "a\nb\n", "");
        let overflow = "panicked at src/main.cheby:1:1:\ninteger overflow\n";
        assert!(leaves_range(&native, &output(101, "a\n", overflow)));
        // It printed something else before.
        assert!(!leaves_range(&native, &output(101, "c\n", overflow)));
        // Another panic.
        let other = overflow.replace("integer overflow", "division by zero");
        assert!(!leaves_range(&native, &output(101, "a\n", &other)));
        // Both overflow, so all must be equal.
        let both = output(101, "a\nb\n", overflow);
        assert!(!leaves_range(&both, &output(101, "a\n", overflow)));
    }

    #[test]
    fn progen_a_caught_overflow_of_js_ends_the_comparison() {
        let native = output(0, "a\nf0: 7\nf1: 8\n", "");
        let caught = "a\nf0 panicked: integer overflow\nf1: 9\n";
        assert!(leaves_range(&native, &output(0, caught, "")));
        // Something else differs first.
        let other = "b\nf0 panicked: integer overflow\n";
        assert!(!leaves_range(&native, &output(0, other, "")));
        // Equal output is compared in full.
        assert!(!leaves_range(&native, &output(1, &native.stdout, "")));
    }
}
