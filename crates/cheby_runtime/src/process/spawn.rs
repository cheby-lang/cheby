//! Starting a child (D-1908, D-1909, D-1916): the description checked on
//! the fiber, then the start as one blocking-pool job over Rust data. What
//! follows on descriptors, signals and the search is Unix's
//! (`spawn/unix.rs`); `spawn/windows.rs` says what Windows does (D-3152).
//!
//! - **Checks** ([`Spec::check`]), before anything starts: kind 13 for
//!   U+0000 in the program, an argument, the directory, a variable's name
//!   or value, for an empty program, for a name that is empty or holds
//!   `=`, and for a stream code out of range or a file code without its
//!   file. A closed `File` is kind 12, found on the fiber and again under
//!   the file's lock in the job.
//! - **The program** ([`resolve`]): one without `/` is searched in the
//!   `PATH` the child gets (`/usr/bin:/bin` when it gets none, as
//!   `execvp` does); a relative one with `/` is made absolute against the
//!   program's own working directory, so `dir` does not change what it
//!   names. Found and not executable is kind 2, not found kind 1.
//! - **The environment**: the program's variables, or none after
//!   `with_empty_env`, with the edits applied in order.
//! - **Streams**: inherited, the null device, a pipe whose child end stays
//!   blocking and whose program end is non-blocking, a copy of a `File`'s
//!   descriptor (moved back over its read-ahead for standard input,
//!   `Disk::child_descriptor`), or standard output's place for a merged
//!   standard error. Under `cheby test` an inherited standard output or
//!   error is an unlinked temporary file under the run's temporary root
//!   ([`capture_file`], D-1918). Every descriptor the runtime makes is
//!   close-on-exec.
//! - **The start** gives the child descriptors 0 to 2 only, the default
//!   action of SIGPIPE and an empty signal mask, in the program's process
//!   group (D-1916). On macOS it is `posix_spawn` with
//!   `POSIX_SPAWN_CLOEXEC_DEFAULT`, which closes every other descriptor in
//!   the child, so a descriptor another thread made without an atomic
//!   close-on-exec flag (`pipe`, `socket` and `accept` there) never
//!   leaks into it. On Linux every descriptor the runtime makes is
//!   close-on-exec atomically, and Rust's `Command` starts the child, which
//!   marks every descriptor from 3 up close-on-exec with `close_range`
//!   before `exec` (D-1923). Only SIGPIPE gets its default action back:
//!   a signal the program ignores stays ignored, as POSIX has it (D-1925).
//!   Rust's `Command` resets SIGPIPE and the mask and no other
//!   disposition, and `posix_spawn` has `POSIX_SPAWN_SETSIGDEF` with
//!   SIGPIPE alone.
//! - **Standard input** (D-1921): a child that inherits it first gets the
//!   bytes the program's reader of standard input read ahead and did not
//!   take (`io::give_back_stdin`), where the descriptor can seek; where it
//!   cannot, they stay with the program.
//! - **A file without `#!`** (D-1926): one the system refuses with
//!   `ENOEXEC` runs as `/bin/sh path args...`, as POSIX has `execvp` do:
//!   glibc's `execvp`, which Rust's `Command` calls, does it on Linux,
//!   and the start retries so on macOS, where `posix_spawn` does not.
//! - **SIGCHLD** (D-1927): before the process's first child starts, an
//!   inherited "ignore" action of SIGCHLD is set back to the default, so
//!   the system keeps each child until the runtime reaps it.
//! - **The exit descriptor**: `pidfd_open` on Linux, which needs Linux 5.3
//!   (an `ENOSYS` kills and reaps the child and fails the start), and a
//!   kqueue with `EVFILT_PROC` and `NOTE_EXIT` elsewhere, where `ESRCH`
//!   means that the child already exited (`child.rs`).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::child::{ExitEvent, Process, exit_descriptor};
use super::error::ProcError;
use super::pipes::ProgramEnd;
use super::registry;
use crate::file::{ChildStream, Disk};

#[cfg(unix)]
#[path = "spawn/unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "spawn/windows.rs"]
mod sys;

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
pub(super) use sys::set_cloexec;
use sys::{OwnedEnd, duplicate, null_device, pipe, resolve, start};

/// Where one of a child's streams goes: `sys_start`'s codes (D-1909).
#[derive(Debug)]
pub(super) enum Slot {
    /// 0: the program's own stream.
    Inherit,
    /// 1: the null device.
    Discard,
    /// 2: a pipe the program reads or writes.
    Piped,
    /// 3: an open `File`.
    File(ChildStream),
    /// 4, standard error only: wherever standard output goes.
    SameAsStdout,
}

impl Slot {
    /// The slot of `code` and its file for stream `index` (0 to 2).
    ///
    /// # Errors
    ///
    /// Kind 13 for a code out of range, 4 for another stream than standard
    /// error, or 3 without a file.
    pub(super) fn of(
        code: i64,
        file: Option<ChildStream>,
        index: usize,
    ) -> Result<Self, ProcError> {
        match (code, file) {
            (0, _) => Ok(Self::Inherit),
            (1, _) => Ok(Self::Discard),
            (2, _) => Ok(Self::Piped),
            (3, Some(file)) => Ok(Self::File(file)),
            (4, _) if index == 2 => Ok(Self::SameAsStdout),
            _ => Err(ProcError::invalid_input()),
        }
    }
}

/// A child to start, as Rust data the start's job owns (D-683).
#[derive(Debug)]
pub(super) struct Spec {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) dir: Option<String>,
    pub(super) clear_env: bool,
    /// The edits of the environment, in order; `None` removes a variable.
    pub(super) env: Vec<(String, Option<String>)>,
    /// Standard input, output and error.
    pub(super) slots: [Slot; 3],
    /// The running fiber's output is captured (D-1918): inherited output
    /// goes to temporary files under `temp_parent`.
    pub(super) capture: bool,
    pub(super) temp_parent: PathBuf,
    /// The key of the runtime that starts the child, for the open-children
    /// registry (D-1917, `process::owner_of`).
    pub(super) owner: u64,
    /// The case of the starting fiber, 0 outside every case: the case's
    /// finish ends the child (D-1971, D-2051, `registry::end_case`).
    pub(super) case: u64,
}

impl Spec {
    /// The checks made before anything starts (module documentation).
    ///
    /// # Errors
    ///
    /// Kind 13.
    pub(super) fn check(&self) -> Result<(), ProcError> {
        let mut texts = std::iter::once(&self.program)
            .chain(&self.args)
            .chain(&self.dir)
            .chain(self.env.iter().map(|(name, _)| name))
            .chain(self.env.iter().filter_map(|(_, value)| value.as_ref()));
        if self.program.is_empty()
            || texts.any(|text| text.contains('\0'))
            || self
                .env
                .iter()
                .any(|(name, _)| name.is_empty() || name.contains('='))
        {
            return Err(ProcError::invalid_input());
        }
        Ok(())
    }

    /// The child's environment: the program's, or none, with the edits.
    fn environment(&self) -> Vec<(OsString, OsString)> {
        let mut vars: Vec<(OsString, OsString)> = if self.clear_env {
            Vec::new()
        } else {
            std::env::vars_os().collect()
        };
        for (name, value) in &self.env {
            vars.retain(|(known, _)| !sys::same_name(known, OsStr::new(name)));
            if let Some(value) = value {
                vars.push((OsString::from(name), OsString::from(value)));
            }
        }
        if self.clear_env {
            sys::complete(&mut vars, &self.env);
        }
        vars
    }
}

/// A started child as the job hands it to the fiber: the process (whose
/// drop kills it and hands it to the reaper, so a start that a
/// cancellation abandoned leaves no child, D-1916), its exit descriptor,
/// the program's ends of its pipes and the temporary files of its captured
/// output.
#[derive(Debug)]
pub(super) struct Spawned {
    pub(super) process: Process,
    /// `None` when the child exited before the descriptor was made.
    pub(super) exit: Option<ExitEvent>,
    /// The program's ends of the pipes of standard input, output and error.
    pub(super) pipes: [Option<ProgramEnd>; 3],
    /// The temporary files of captured standard output and error.
    pub(super) captured: [Option<fs::File>; 2],
}

/// What one of the child's descriptors 0 to 2 is.
#[derive(Debug)]
enum ChildFd {
    /// That same descriptor of the program, inherited.
    Same,
    /// A descriptor of the runtime, made the child's.
    Own(OwnedEnd),
}

/// The start's job (module documentation).
///
/// # Errors
///
/// The start's failure (D-1916).
pub(super) fn spawn(spec: &Spec) -> Result<Spawned, ProcError> {
    #[cfg(unix)]
    registry::default_ignored_sigchld();
    let env = spec.environment();
    let path = resolve(&spec.program, &env).map_err(|error| ProcError::of_start(&error))?;
    let mut captured: [Option<fs::File>; 2] = [None, None];
    let mut pipes: [Option<ProgramEnd>; 3] = [None, None, None];
    let [stdin, stdout, stderr] = &spec.slots;
    let other = |error: io::Error| ProcError::of_other(&error);
    let child_stdin = match stdin {
        Slot::Inherit | Slot::SameAsStdout => ChildFd::Same,
        Slot::Discard => ChildFd::Own(null_device(false).map_err(other)?),
        Slot::Piped => {
            let (child, program) = pipe(false).map_err(other)?;
            pipes[0] = Some(program);
            ChildFd::Own(child)
        }
        Slot::File(file) => file_fd(file, 0, spec, &mut captured)?,
    };
    let child_stdout = output_fd(stdout, 1, spec, &mut captured, &mut pipes)?;
    let child_stderr = match stderr {
        Slot::SameAsStdout => match &child_stdout {
            ChildFd::Same => ChildFd::Own(duplicate(1).map_err(other)?),
            ChildFd::Own(fd) => ChildFd::Own(fd.try_clone().map_err(other)?),
        },
        slot @ (Slot::Inherit | Slot::Discard | Slot::Piped | Slot::File(_)) => {
            output_fd(slot, 2, spec, &mut captured, &mut pipes)?
        }
    };
    if matches!(child_stdin, ChildFd::Same) {
        // D-1921: the child first gets the bytes the program's reader of
        // standard input read ahead, where the descriptor can seek.
        crate::io::give_back_stdin();
    }
    let Some(starting) = registry::begin_start(spec.owner) else {
        return Err(ProcError::other("the program is ending"));
    };
    let pid = start(
        &path,
        spec,
        &env,
        [&child_stdin, &child_stdout, &child_stderr],
    )
    .map_err(|error| ProcError::of_start(&error))?;
    let process = Process::new(pid);
    if !registry::opened(pid, spec.owner, spec.case) {
        // D-1917: the run ended while this start was on the blocking pool:
        // the child is killed at once and left to the reaper.
        process.abandon();
        return Err(ProcError::other("the program is ending"));
    }
    drop(starting);
    // The child's ends close here, in the program.
    drop((child_stdin, child_stdout, child_stderr));
    let exit = exit_descriptor(&process)?;
    Ok(Spawned {
        process,
        exit,
        pipes,
        captured,
    })
}

/// The child's descriptor `index` (1 or 2) for an output `slot`.
fn output_fd(
    slot: &Slot,
    index: usize,
    spec: &Spec,
    captured: &mut [Option<fs::File>; 2],
    pipes: &mut [Option<ProgramEnd>; 3],
) -> Result<ChildFd, ProcError> {
    let other = |error: io::Error| ProcError::of_other(&error);
    match slot {
        Slot::Inherit | Slot::SameAsStdout => inherited(index, index, spec, captured),
        Slot::Discard => Ok(ChildFd::Own(null_device(true).map_err(other)?)),
        Slot::Piped => {
            let (child, program) = pipe(true).map_err(other)?;
            if let Some(end) = pipes.get_mut(index) {
                *end = Some(program);
            }
            Ok(ChildFd::Own(child))
        }
        Slot::File(file) => file_fd(file, index, spec, captured),
    }
}

/// The program's own stream `stream` (0 to 2) as the child's descriptor
/// `index`: for captured output (D-1918), that stream's temporary file;
/// else the same descriptor when the numbers agree, or a copy, so that no
/// descriptor of the child is set from one that an earlier action changed.
fn inherited(
    stream: usize,
    index: usize,
    spec: &Spec,
    captured: &mut [Option<fs::File>; 2],
) -> Result<ChildFd, ProcError> {
    let other = |error: io::Error| ProcError::of_other(&error);
    if spec.capture
        && let Some(slot) = stream.checked_sub(1).and_then(|at| captured.get_mut(at))
    {
        let file = match slot {
            Some(file) => file,
            None => slot.insert(capture_file(&spec.temp_parent).map_err(other)?),
        };
        return Ok(ChildFd::Own(OwnedEnd::from(
            file.try_clone().map_err(other)?,
        )));
    }
    if stream == index {
        return Ok(ChildFd::Same);
    }
    Ok(ChildFd::Own(duplicate(stream).map_err(other)?))
}

/// The child's descriptor `index` for a `File` (D-1909): a standard
/// stream's handle is that stream of the program, as `inherited()` is
/// (D-1924). A handle that reads, standard input's included, given as
/// standard output or error, or one that writes given as standard input,
/// is kind 13 (D-1924).
fn file_fd(
    file: &ChildStream,
    index: usize,
    spec: &Spec,
    captured: &mut [Option<fs::File>; 2],
) -> Result<ChildFd, ProcError> {
    match file {
        ChildStream::Std(stream) => {
            let stream = usize::try_from(*stream).map_err(|_| ProcError::invalid_input())?;
            if (stream == 0) != (index == 0) {
                return Err(ProcError::invalid_input());
            }
            inherited(stream, index, spec, captured)
        }
        ChildStream::Disk(disk) => disk_fd(disk, index == 0),
    }
}

/// A copy of a file's descriptor (`Disk::child_descriptor`).
fn disk_fd(disk: &Arc<Disk>, input: bool) -> Result<ChildFd, ProcError> {
    disk.child_descriptor(input)
        .map(|file| ChildFd::Own(OwnedEnd::from(file)))
        .map_err(ProcError::from)
}

/// A new temporary file for a child's captured output (D-1918), already
/// unlinked: `cheby-output-<16 hex digits>` under `parent`, mode 0600,
/// named as scratch directories are (`file::new_random_name`).
///
/// # Errors
///
/// The creation's or the unlink's error.
pub(super) fn capture_file(parent: &Path) -> io::Result<fs::File> {
    let (path, file) = crate::file::new_random_name(parent, "cheby-output-", sys::open_private)?;
    fs::remove_file(&path)?;
    Ok(file)
}
