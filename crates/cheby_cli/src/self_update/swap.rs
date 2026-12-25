//! Putting a new `cheby` in the place of one that runs, on Windows (D-3243).
//!
//! Windows neither deletes nor replaces the file of a running program, and it
//! lets one be renamed. So the old binary is renamed to `.cheby-old-<id>.exe`
//! beside it and the new one takes its name. When the second rename fails, the
//! first is undone. An old binary can be deleted once no process runs it,
//! which each later `cheby` tries ([`sweep`]).
//!
//! The two renames are done under a lock on `.cheby-update.lock` in the same
//! directory, so that two updates at once follow one another. `install.ps1`
//! uses the same names, and opens the lock's file for itself alone, which
//! fails while this side has it open, and the other way round. The file stays:
//! an update that deleted it could take the lock from under another.
//!
//! The code is the same on every system, for its tests; only Windows uses it.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How the names of old binaries start.
const OLD: &str = ".cheby-old-";
/// How the names of the directories of updates start.
pub(super) const WORK: &str = ".cheby-update-";
/// The file of the lock.
const LOCK: &str = ".cheby-update.lock";

/// How long an update waits for another one's renames.
const LOCK_WAIT: Duration = Duration::from_secs(60);
/// How long a rename is tried again while a virus scanner has the file open.
const BUSY_WAIT: Duration = Duration::from_secs(5);
/// The pause between two tries.
const PAUSE: Duration = Duration::from_millis(50);
/// After how long the directory of an update belongs to one that was killed.
const ABANDONED: Duration = Duration::from_hours(24);

/// Windows's error for a file that another process has open.
const SHARING_VIOLATION: i32 = 32;
/// Windows's error for access that is denied, also to a file about to vanish.
const ACCESS_DENIED: i32 = 5;

/// Puts `new` in the place of `exe`, which may be running.
///
/// # Errors
///
/// The text of a tool error. `exe` is then what it was, unless the text says
/// where it is.
pub(super) fn replace(new: &Path, exe: &Path) -> Result<(), String> {
    let error = |e: io::Error| format!("cannot replace `{}`: {e}", exe.display());
    let dir = exe
        .parent()
        .ok_or_else(|| format!("`{}` has no directory", exe.display()))?;
    let _lock = lock(dir).map_err(error)?;
    let old = old_name(dir);
    // None is there when an update was killed between its two renames.
    let moved = match patiently(|| fs::rename(exe, &old)) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(error(e)),
    };
    let Err(failed) = patiently(|| fs::rename(new, exe)) else {
        return Ok(());
    };
    if moved && let Err(e) = patiently(|| fs::rename(&old, exe)) {
        return Err(format!(
            "cannot replace `{}`: {failed}. The old `cheby` is `{}` now, and it cannot be moved \
             back: {e}",
            exe.display(),
            old.display()
        ));
    }
    Err(error(failed))
}

/// Deletes what earlier updates of `exe`, the running `cheby`, left beside
/// it: old binaries that no process runs any more, and the directories of
/// updates that were killed. Nothing here is an error, and nothing is written
/// when nothing is left. An update that is running keeps what it has.
pub(super) fn sweep(exe: &Path) {
    let Some(dir) = exe.parent() else { return };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let left: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(OLD) || (name.starts_with(WORK) && is_abandoned(entry))
        })
        .map(|entry| entry.path())
        .collect();
    if left.is_empty() {
        return;
    }
    // Without the lock an update may be between its renames, and need the old
    // binary back.
    let Ok(lock) = File::create(dir.join(LOCK)) else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    for path in left {
        let _ = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
}

/// Whether the directory `entry` of an update is a day old.
fn is_abandoned(entry: &fs::DirEntry) -> bool {
    entry
        .metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > ABANDONED))
}

/// A name in `dir` that no old binary has.
fn old_name(dir: &Path) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    dir.join(format!("{OLD}{}-{now:x}.exe", std::process::id()))
}

/// Takes the lock of the updates in `dir`, which ends with the file it
/// returns.
fn lock(dir: &Path) -> io::Result<File> {
    let path = dir.join(LOCK);
    retry(LOCK_WAIT, || {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
            Err(TryLockError::Error(e)) => Err(e),
        }
    })
    .map_err(|e| {
        if e.kind() == io::ErrorKind::WouldBlock {
            io::Error::new(e.kind(), "another update does not end")
        } else {
            e
        }
    })
}

/// `rename`, tried again for a while when the file is in use.
fn patiently(rename: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    retry(BUSY_WAIT, rename)
}

/// `action`, tried again for as long as `wait` while a file is in use.
fn retry<T>(wait: Duration, mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = std::time::Instant::now();
    loop {
        match action() {
            Err(e) if is_busy(&e) && start.elapsed() < wait => std::thread::sleep(PAUSE),
            result => return result,
        }
    }
}

/// Whether `error` says that another process has the file.
fn is_busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || (cfg!(windows)
            && matches!(
                error.raw_os_error(),
                Some(SHARING_VIOLATION | ACCESS_DENIED)
            ))
}

#[cfg(test)]
#[path = "swap_tests.rs"]
mod tests;
