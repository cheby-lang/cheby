//! The JS host that `cheby run` and `cheby test` start (D-2260).

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Error;

/// A host that runs a JS build on this machine (D-2252, D-2260).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Host {
    /// Node, which runs without `--host`.
    #[default]
    Node,
    Bun,
}

impl Host {
    /// The command's name on `PATH`.
    const fn command(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Bun => "bun",
        }
    }

    /// The oldest version that the target supports (D-2252, D-2316).
    const fn oldest(self) -> (u32, u32) {
        match self {
            Self::Node => (24, 0),
            Self::Bun => (1, 4),
        }
    }

    /// The oldest version, as the host writes versions.
    const fn needs(self) -> &'static str {
        match self {
            Self::Node => "24",
            Self::Bun => "1.4",
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Node => "Node",
            Self::Bun => "Bun",
        })
    }
}

/// The host's program, once it is known to be new enough.
///
/// # Errors
///
/// A tool error that names the host and the version it needs, when `PATH`
/// has no such host or an older one.
pub(crate) fn find(host: Host) -> Result<PathBuf, Error> {
    let command = host.command();
    let needs = host.needs();
    let output = Command::new(command)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::new(format!(
                    "there is no `{command}` on `PATH`; `--target js` needs {host} {needs} or later"
                ))
            } else {
                Error::new(format!("cannot run `{command}`: {e}"))
            }
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim();
    let version = version(text).filter(|_| output.status.success());
    match version {
        Some(version) if version >= host.oldest() => Ok(PathBuf::from(command)),
        Some(_) => Err(Error::new(format!(
            "`{command}` on `PATH` is {text}; `--target js` needs {host} {needs} or later"
        ))),
        None => Err(Error::new(format!(
            "`{command} --version` gave no version; `--target js` needs {host} {needs} or later"
        ))),
    }
}

/// The first two numbers of a version such as `v24.1.0`.
fn version(text: &str) -> Option<(u32, u32)> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut parts = text.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The command that runs the build in `dir` with the program's name and
/// arguments. It has the streams and the environment of this process.
pub(crate) fn command(program: &Path, dir: &Path, name: &str, args: &[String]) -> Command {
    let mut command = Command::new(program);
    command
        .arg(dir.join(cheby_js::link::MAIN))
        .args(args)
        // `env::program_name()` is the package's name (D-369, D-2274);
        // `runtime-js/host.mjs` reads the variable and removes it.
        .env("CHEBY_PROGRAM_NAME", name);
    command
}

/// Runs `command` in place of this process, so that signals and the exit
/// status need no one between. It returns only when it fails.
#[cfg(unix)]
pub(crate) fn replace_process(mut command: Command) -> Result<i32, Error> {
    use std::os::unix::process::CommandExt as _;
    let e = command.exec();
    Err(cannot_run(&command, &e))
}

/// [`run`]: the system has no way to replace a process. The console's
/// events, such as Ctrl-C, are the host's alone.
#[cfg(not(unix))]
pub(crate) fn replace_process(command: Command) -> Result<i32, Error> {
    #[cfg(windows)]
    cheby_runtime::process::leave_events_to_child();
    run(command)
}

/// Runs `command` and waits for its exit status. A signal that ends the
/// host gives 128 and its number, as in a shell.
pub(crate) fn run(mut command: Command) -> Result<i32, Error> {
    let status = command.status().map_err(|e| cannot_run(&command, &e))?;
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return Ok(signal.saturating_add(128));
    }
    Ok(status.code().unwrap_or(1))
}

fn cannot_run(command: &Command, e: &std::io::Error) -> Error {
    Error::new(format!(
        "cannot run `{}`: {e}",
        command.get_program().display()
    ))
}

#[cfg(test)]
mod tests {
    use super::{Host, version};

    #[test]
    fn versions_are_compared_by_their_first_two_numbers() {
        assert_eq!(version("v24.1.0"), Some((24, 1)));
        assert_eq!(version("1.10.3"), Some((1, 10)));
        assert!(version("1.10.3") > version("1.2.0"));
        assert!(version("v22.9.0").unwrap() < Host::Node.oldest());
        assert_eq!(version("nothing"), None);
    }
}
