//! A child's exit on the poller, on Unix (`child.rs`): a pidfd on Linux, a
//! kqueue elsewhere.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use mio::unix::SourceFd;

use crate::process::error::ProcError;
use crate::process::registry::Pid;
use crate::sched::Shared;
use crate::sched::io::IoHandle;

/// The exit descriptor, not yet on the poller.
pub(in crate::process) type ExitEvent = OwnedFd;

/// A pidfd for `pid` (Linux 5.3, D-1916).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn open_exit(pid: Pid) -> Result<Option<OwnedFd>, ProcError> {
    // SAFETY: `pidfd_open` takes two integers and returns a descriptor,
    // close-on-exec, or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        // Any failure, `ENOSYS` before Linux 5.3 or `EPERM` from a seccomp
        // filter among them, is kind 0 and names the call; the caller kills
        // and reaps the child.
        let error = io::Error::last_os_error();
        let message = if error.raw_os_error() == Some(libc::ENOSYS) {
            "starting a process needs pidfd_open, which Linux has from 5.3 on".to_owned()
        } else {
            format!(
                "starting a process needs pidfd_open, which failed: {}",
                crate::io::os_message(&error)
            )
        };
        return Err(ProcError::other(&message));
    }
    let fd = libc::c_int::try_from(fd).map_err(|_| ProcError::other("pidfd_open"))?;
    // SAFETY: the call made `fd`, owned by nothing else.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// A kqueue that reports `pid`'s exit, or `None` when it already exited
/// (`ESRCH`).
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(super) fn open_exit(pid: Pid) -> Result<Option<OwnedFd>, ProcError> {
    // SAFETY: `kqueue` takes nothing and returns a descriptor or -1.
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return Err(ProcError::of_other(&io::Error::last_os_error()));
    }
    // SAFETY: the call made `kq`, owned by nothing else.
    let kq = unsafe { OwnedFd::from_raw_fd(kq) };
    crate::process::spawn::set_cloexec(&kq).map_err(|error| ProcError::of_other(&error))?;
    let ident = usize::try_from(pid).map_err(|_| ProcError::other("the child's id"))?;
    // SAFETY: a zeroed `kevent` is valid; its fields are set below.
    let mut change: libc::kevent = unsafe { std::mem::zeroed() };
    change.ident = ident;
    change.filter = libc::EVFILT_PROC;
    change.flags = libc::EV_ADD | libc::EV_ONESHOT;
    change.fflags = libc::NOTE_EXIT;
    // SAFETY: one live change, no event list and no timeout.
    let added = unsafe {
        libc::kevent(
            kq.as_raw_fd(),
            &raw const change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if added < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(ProcError::of_other(&error));
    }
    Ok(Some(kq))
}

/// Whether the exit descriptor `fd` reports the exit now, without
/// waiting: the pidfd is readable.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn exited(fd: &OwnedFd) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one live `pollfd`, no timeout.
    let ready = unsafe { libc::poll(&raw mut poll, 1, 0) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ready > 0)
}

/// Whether the exit descriptor `fd` reports the exit now, without
/// waiting: the kqueue gives its `NOTE_EXIT` event, taking it.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn exited(fd: &OwnedFd) -> io::Result<bool> {
    // SAFETY: a zeroed `kevent` and `timespec` are valid.
    let (mut event, now): (libc::kevent, libc::timespec) =
        unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    // SAFETY: no changes, one live event slot, a zero timeout.
    let got = unsafe {
        libc::kevent(
            fd.as_raw_fd(),
            std::ptr::null(),
            0,
            &raw mut event,
            1,
            &raw const now,
        )
    };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(got > 0)
}

/// A child's exit descriptor on the poller.
#[derive(Debug)]
pub(super) struct ExitWatch {
    fd: OwnedFd,
    io: IoHandle,
}

impl ExitWatch {
    /// Registers `fd` on `runtime`'s poller.
    ///
    /// # Errors
    ///
    /// The registration's error; `fd` is then closed.
    pub(super) fn new(runtime: &Shared, fd: ExitEvent) -> io::Result<Self> {
        let raw = fd.as_raw_fd();
        let io = IoHandle::register_for(runtime, &mut SourceFd(&raw), mio::Interest::READABLE)?;
        Ok(Self { fd, io })
    }

    /// The entry a fiber waits on.
    pub(super) fn io(&self) -> &IoHandle {
        &self.io
    }

    /// Whether the descriptor reports the exit, without waiting.
    ///
    /// # Errors
    ///
    /// The system's error.
    pub(super) fn exited(&self) -> io::Result<bool> {
        exited(&self.fd)
    }
}

impl Drop for ExitWatch {
    fn drop(&mut self) {
        // Then `fd` drops, which closes the descriptor.
        let raw = self.fd.as_raw_fd();
        self.io.deregister(&mut SourceFd(&raw));
    }
}
