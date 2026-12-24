//! What a command that fetches a file for the toolchain shares: `cheby
//! verify`'s solver (D-2707) and Microsoft's libraries for Windows
//! (D-2479, D-3132). Each downloads with the `curl` on `PATH` into a
//! [`WorkDir`] beside its final place, checks what it got, and renames.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::Error;

/// A work directory this old was left by a command that was killed.
const LEFT_AFTER: Duration = Duration::from_hours(24);

/// How the names of work directories start.
const WORK_PREFIX: &str = ".fetch-";

/// Where [`download`] may read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The URL and wherever its server redirects to.
    Anywhere,
    /// The host of the URL alone, with these options of `curl`, [`HTTPS`]
    /// but in tests: a redirect is an error.
    Host(&'static [&'static str]),
}

/// The options of a download over HTTPS and nothing else.
pub const HTTPS: &[&str] = &["--proto", "=https"];

/// Downloads `url` into the file `to` with the `curl` on `PATH`, for the
/// command `by`.
///
/// # Errors
///
/// A missing `curl`, and a download that fails.
pub fn download(url: &str, to: &Path, from: Origin, by: &str) -> Result<(), Error> {
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--silent", "--show-error", "--retry", "2"]);
    match from {
        Origin::Anywhere => {
            curl.arg("--location");
        }
        // Without `--location` the page of a redirect would be the file.
        Origin::Host(options) => {
            curl.args(options);
            curl.args(["--location", "--max-redirs", "0"]);
        }
    }
    curl.arg("--output").arg(to).arg(url);
    run_tool(curl, "curl", &format!("download `{url}`"), by).map(drop)
}

/// Runs `command`, `name` in messages, for the command `by`; a missing
/// program and a failure are tool errors that say what it was `doing`.
///
/// # Errors
///
/// As above.
pub fn run_tool(mut command: Command, name: &str, doing: &str, by: &str) -> Result<Output, Error> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| {
        Error::new(if e.kind() == std::io::ErrorKind::NotFound {
            format!("`{by}` needs `{name}` on `PATH` to {doing}")
        } else {
            format!("cannot run `{name}` to {doing}: {e}")
        })
    })?;
    if output.status.success() {
        return Ok(output);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    Err(Error::new(if stderr.is_empty() {
        format!("cannot {doing}: `{name}` failed ({})", output.status)
    } else {
        format!("cannot {doing}: {stderr}")
    }))
}

/// A new directory beside the place that what it holds is renamed to, so
/// the rename stays on one file system; deleted on drop.
#[derive(Debug)]
pub struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    /// A new directory in `parent`, which is created when it is missing, to
    /// fetch `what`. Deletes those that a killed command left there.
    ///
    /// # Errors
    ///
    /// When a directory cannot be created.
    pub fn new(parent: &Path, what: &str) -> Result<Self, Error> {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{WORK_PREFIX}{}-{n}", std::process::id()));
        fs::create_dir_all(parent)
            .and_then(|()| {
                delete_left(parent);
                fs::create_dir(&path)
            })
            .map_err(|e| {
                Error::new(format!(
                    "cannot create `{}` to fetch {what}: {e}",
                    path.display()
                ))
            })?;
        Ok(Self { path })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Deletes the work directories in `parent` that no command has written to
/// for a day. Whatever cannot be read or deleted stays.
fn delete_left(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= LEFT_AFTER));
        if old && entry.file_name().to_string_lossy().starts_with(WORK_PREFIX) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
