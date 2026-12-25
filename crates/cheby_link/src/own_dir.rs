//! Directories that `cheby` makes for itself, and whose they are: a fresh
//! one that only its user can write, whether one is the user's, and whether
//! the process that made one is still there (D-959, D-1112, D-1127). Unix
//! answers with modes, user ids and `kill`, Windows with access lists
//! (`access.rs`, D-3171, D-3172). The browser build of the compiler,
//! which is for WASI, has no users and no processes: it owns nothing and
//! sweeps nothing.

#[cfg(windows)]
pub use crate::access::{create_private, is_own_directory, process_alive, write_problem};
#[cfg(unix)]
pub use unix::{create_private, is_own_directory, process_alive};

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
    use std::path::Path;

    /// Creates the directory `path`, whose parent exists, for its owner alone.
    ///
    /// # Errors
    ///
    /// The system's error, also when `path` exists.
    pub fn create_private(path: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }

    /// Whether `path` is a directory of the effective user.
    /// `symlink_metadata` never follows a symbolic link, so a link is not a
    /// directory here and is never deleted.
    #[must_use]
    pub fn is_own_directory(path: &Path) -> bool {
        // SAFETY: `geteuid` takes no arguments, cannot fail and touches no
        // memory of ours.
        let euid = unsafe { libc::geteuid() };
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == euid)
    }

    /// Whether the process `pid` exists: `kill(pid, 0)` succeeds or fails
    /// with anything but `ESRCH`, such as `EPERM` for another user's process.
    /// A pid that `pid_t` cannot hold, or 0, counts as alive, so it is never
    /// swept.
    #[must_use]
    pub fn process_alive(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return true;
        };
        if pid <= 0 {
            return true;
        }
        // SAFETY: signal 0 sends nothing: `kill` only checks that the process
        // exists and may be signalled, and touches no memory of ours. `pid` is
        // positive, so it names one process, never a process group.
        let result = unsafe { libc::kill(pid, 0) };
        result == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}

/// Creates the directory `path`, whose parent exists.
///
/// # Errors
///
/// The system's error, also when `path` exists.
#[cfg(not(any(unix, windows)))]
pub fn create_private(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Without users no directory is known to be ours.
#[cfg(not(any(unix, windows)))]
#[must_use]
pub fn is_own_directory(_path: &std::path::Path) -> bool {
    false
}

/// Without a way to ask, every process counts as running.
#[cfg(not(any(unix, windows)))]
#[must_use]
pub fn process_alive(_pid: u32) -> bool {
    true
}
