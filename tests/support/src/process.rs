//! Running a command with optional input, captured output and a timeout.
//!
//! The harnesses' timeouts are multiplied by `CHEBY_HARNESS_SCALE`
//! ([`scaled_timeout`], D-722), for slow machines, emulators and
//! sanitizer builds.
//!
//! A child inherits none of [`CLEARED_ENV`] unless its command sets the
//! variable itself (D-1043): a developer's `CHEBY_BACKTRACE=1` never
//! changes a golden.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Multiplies the harnesses' timeouts (D-722).
pub const HARNESS_SCALE_ENV: &str = "CHEBY_HARNESS_SCALE";

/// The largest `CHEBY_HARNESS_SCALE` (D-748).
pub const MAX_HARNESS_SCALE: u32 = 100;

/// The factor `CHEBY_HARNESS_SCALE` sets ([`parse_harness_scale`]).
///
/// # Errors
///
/// Returns a message if the variable is set to anything but a whole number
/// from 1 to 100. The harness then stops with status 2, as for the other
/// harness variables (D-567).
pub fn harness_scale() -> Result<u32, String> {
    parse_harness_scale(std::env::var_os(HARNESS_SCALE_ENV))
}

/// [`harness_scale`] with the variable's value passed in: a whole number
/// from 1 to 100, written in decimal digits, with surrounding whitespace
/// ignored. Unset or empty is 1, as an empty value of the other harness
/// variables is no setting (D-567). Anything else is an error
/// (D-748).
///
/// # Errors
///
/// As [`harness_scale`].
pub fn parse_harness_scale(value: Option<OsString>) -> Result<u32, String> {
    let Some(value) = value else {
        return Ok(1);
    };
    let text = value
        .into_string()
        .map_err(|v| format!("{HARNESS_SCALE_ENV}: not valid UTF-8: {}", v.display()))?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(1);
    }
    let invalid = || {
        format!("{HARNESS_SCALE_ENV}: `{text}` is not a whole number from 1 to {MAX_HARNESS_SCALE}")
    };
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    match text.parse::<u32>() {
        Ok(n) if (1..=MAX_HARNESS_SCALE).contains(&n) => Ok(n),
        _ => Err(invalid()),
    }
}

/// `base` multiplied by `CHEBY_HARNESS_SCALE` ([`harness_scale`]).
///
/// # Errors
///
/// As [`harness_scale`].
pub fn scaled_timeout(base: Duration) -> Result<Duration, String> {
    harness_scale().map(|scale| scale_timeout(base, scale))
}

/// `base` multiplied by `scale`, saturating.
#[must_use]
pub fn scale_timeout(base: Duration, scale: u32) -> Duration {
    base.saturating_mul(scale)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit code, or `None` if the process was killed by a signal or
    /// by the timeout.
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl RunOutput {
    /// Describes how the process ended, for messages.
    #[must_use]
    pub fn describe_status(&self) -> String {
        match (self.timed_out, self.status) {
            (true, _) => "timed out".to_owned(),
            (false, Some(code)) => format!("exit code {code}"),
            (false, None) => "killed by a signal".to_owned(),
        }
    }
}

/// The variables a developer may set that no harness child inherits unless
/// the test sets them itself (D-1043; D-747's `CHEBY_THREADS` is handled by
/// `threads::apply`).
pub const CLEARED_ENV: &[&str] = &["CHEBY_BACKTRACE"];

/// Removes each of [`CLEARED_ENV`] from `cmd`'s environment unless `cmd`
/// sets it (or removes it) itself: what [`run`] does to every child, and
/// what a harness that spawns its children another way calls (D-1043).
pub fn clear_inherited(cmd: &mut Command) {
    for key in CLEARED_ENV {
        if !cmd.get_envs().any(|(name, _)| name == OsStr::new(key)) {
            cmd.env_remove(key);
        }
    }
}

/// Runs `cmd`, feeding it `stdin` (or nothing), and kills it after
/// `timeout`. Output is decoded lossily as UTF-8 with `\r\n` normalized to
/// `\n`, so goldens are the same on every platform. Each of
/// [`CLEARED_ENV`] is removed from the child's environment unless `cmd`
/// sets it ([`clear_inherited`], D-1043).
///
/// # Errors
///
/// Returns a message if the process cannot be started or waited for.
pub fn run(mut cmd: Command, stdin: Option<&[u8]>, timeout: Duration) -> Result<RunOutput, String> {
    clear_inherited(&mut cmd);
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {cmd:?}: {e}"))?;

    let writer = match (stdin, child.stdin.take()) {
        (Some(input), Some(mut pipe)) => {
            let input = input.to_vec();
            // A program may exit without reading its input, so a broken
            // pipe is not an error.
            Some(thread::spawn(move || {
                let _ = pipe.write_all(&input);
            }))
        }
        (Some(_), None) => return Err("stdin of the child is not piped".to_owned()),
        (None, _) => None,
    };
    let stdout = read_in_background(child.stdout.take().ok_or("stdout is not piped")?);
    let stderr = read_in_background(child.stderr.take().ok_or("stderr is not piped")?);

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if start.elapsed() > timeout => {
                timed_out = true;
                let _ = child.kill();
                break child.wait().map_err(|e| e.to_string())?;
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    };

    if let Some(writer) = writer {
        let _ = writer.join();
    }
    Ok(RunOutput {
        status: if timed_out { None } else { status.code() },
        stdout: normalize(&stdout.join().unwrap_or_default()),
        stderr: normalize(&stderr.join().unwrap_or_default()),
        timed_out,
    })
}

/// The `PATH` on which the tests find `sh` and Unix's other tools, when
/// this process's own lacks them: on Windows, with the tools of the Git that
/// is on it at its end, so that no program of Windows gives way to one of
/// them (D-3154). `None` when `sh` is there already, or no such Git is.
#[must_use]
pub fn path_with_unix_tools() -> Option<OsString> {
    if !cfg!(windows) {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    let mut places: Vec<_> = std::env::split_paths(&path).collect();
    if places.iter().any(|place| place.join("sh.exe").is_file()) {
        return None;
    }
    // `git.exe` is in `cmd` or `bin` of its directory.
    let tools = places
        .iter()
        .filter(|place| place.join("git.exe").is_file())
        .filter_map(|place| Some(place.parent()?.join("usr").join("bin")))
        .find(|tools| tools.join("sh.exe").is_file())?;
    places.push(tools);
    std::env::join_paths(places).ok()
}

/// Writes the shell script `text`, which starts with `#!/bin/sh`, to `path`
/// and returns the program that runs it: the file itself, and on Windows,
/// which knows no `#!`, a batch file beside it that gives it to `sh`
/// (D-3154). `$0` is `path` either way, and the program's bytes change with
/// the text.
///
/// # Errors
///
/// When a file cannot be written.
pub fn shell_script(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    std::fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
        Ok(path.to_path_buf())
    }
    #[cfg(not(unix))]
    {
        use std::hash::{DefaultHasher, Hash as _, Hasher as _};
        let mut hash = DefaultHasher::new();
        text.hash(&mut hash);
        let batch = path.with_extension("cmd");
        std::fs::write(
            &batch,
            format!("@rem {:x}\r\n@sh \"%~dpn0\" %*\r\n", hash.finish()),
        )?;
        Ok(batch)
    }
}

/// Lets [`interrupt`] reach the child that `cmd` starts, and no other
/// process. On Windows an interrupt is an event for a group of processes on
/// one console: the child gets a group of its own, and this process a
/// console when it has none (D-3153).
pub fn interruptible(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;

        use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleCP};
        use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
        // SAFETY: neither call takes a pointer.
        unsafe {
            if GetConsoleCP() == 0 {
                AllocConsole();
            }
        }
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Sends `signal`, such as `INT`, to `child`, which [`interruptible`] made
/// ready. On Windows the one signal is Ctrl-Break, which stands for `INT`: a
/// group of its own ignores Ctrl-C (D-3153).
///
/// # Errors
///
/// Returns a message when the signal cannot be sent.
pub fn interrupt(child: &Child, signal: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
        if signal != "INT" {
            return Err(format!("Windows has no {signal}"));
        }
        // SAFETY: the call takes no pointer.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let status = Command::new("sh")
            .args(["-c", &format!("kill -{signal} {}", child.id())])
            .status()
            .map_err(|e| format!("cannot run sh: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("kill -{signal} failed"))
        }
    }
}

fn read_in_background(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// Decodes output and normalizes line endings.
#[must_use]
pub fn normalize(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale(value: &str) -> Result<u32, String> {
        parse_harness_scale(Some(value.into()))
    }

    #[test]
    fn the_scale_defaults_to_one() {
        assert_eq!(parse_harness_scale(None), Ok(1));
        assert_eq!(scale(""), Ok(1));
        assert_eq!(scale("  "), Ok(1));
    }

    #[test]
    fn the_scale_is_a_whole_number_from_1_to_100() {
        assert_eq!(scale("1"), Ok(1));
        assert_eq!(scale("4"), Ok(4));
        assert_eq!(scale(" 10\n"), Ok(10));
        assert_eq!(scale("100"), Ok(100));
        assert_eq!(scale("007"), Ok(7));
        for bad in ["0", "101", "-1", "+2", "1.5", "2x", "four", "99999999999"] {
            let err = scale(bad).unwrap_err();
            assert!(
                err.starts_with("CHEBY_HARNESS_SCALE: ") && err.contains("1 to 100"),
                "{bad}: {err}"
            );
        }
    }

    /// D-1043: a child inherits no `CHEBY_BACKTRACE` unless its command
    /// sets it, or removes it, itself.
    #[test]
    fn ui_env_backtrace_cleared_unless_set() {
        let removed = |cmd: &Command| -> Vec<(OsString, Option<OsString>)> {
            cmd.get_envs()
                .map(|(k, v)| (k.to_owned(), v.map(OsStr::to_owned)))
                .collect()
        };
        let mut plain = Command::new("cheby");
        clear_inherited(&mut plain);
        assert_eq!(removed(&plain), [("CHEBY_BACKTRACE".into(), None)]);
        let mut set = Command::new("cheby");
        set.env("CHEBY_BACKTRACE", "1");
        clear_inherited(&mut set);
        assert_eq!(
            removed(&set),
            [("CHEBY_BACKTRACE".into(), Some("1".into()))]
        );
        let mut gone = Command::new("cheby");
        gone.env_remove("CHEBY_BACKTRACE");
        clear_inherited(&mut gone);
        assert_eq!(removed(&gone), [("CHEBY_BACKTRACE".into(), None)]);
    }

    /// A child that `run` starts sees no inherited `CHEBY_BACKTRACE`, and
    /// one its command sets.
    #[test]
    fn ui_env_run_clears_backtrace() {
        let timeout = Duration::from_secs(60);
        let mut plain = Command::new("sh");
        plain.args(["-c", "printf '%s' \"${CHEBY_BACKTRACE-unset}\""]);
        assert_eq!(run(plain, None, timeout).unwrap().stdout, "unset");
        let mut set = Command::new("sh");
        set.args(["-c", "printf '%s' \"${CHEBY_BACKTRACE-unset}\""])
            .env("CHEBY_BACKTRACE", "1");
        assert_eq!(run(set, None, timeout).unwrap().stdout, "1");
    }

    #[test]
    fn timeouts_are_multiplied() {
        let base = Duration::from_secs(60);
        assert_eq!(scale_timeout(base, 1), base);
        assert_eq!(scale_timeout(base, 3), Duration::from_secs(180));
        assert_eq!(
            scale_timeout(Duration::from_secs(180), 100),
            Duration::from_secs(18_000)
        );
        assert_eq!(scale_timeout(Duration::MAX, 2), Duration::MAX);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    /// D-3154: the tests find `sh`, on the `PATH` they have or on the one
    /// they are given.
    // @decisions: D-3154
    #[test]
    fn unix_tools_are_found() {
        let path = super::path_with_unix_tools()
            .or_else(|| std::env::var_os("PATH"))
            .expect("a PATH");
        assert!(std::env::split_paths(&path).any(|place| place.join("sh.exe").is_file()));
    }
}
