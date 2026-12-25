//! Processes on Windows (D-3152): each open child's handle, by its process
//! id, and how a child is ended.
//!
//! The system gives a process id to no other process while a handle to its
//! process is open. So a child's handle stays in [`PROCESSES`] until the
//! child is reaped or handed over, and an id names its child until then, as
//! a Unix id does. Windows keeps nothing of an ended process but what its
//! handles hold, so there is no reaper: handing a child over closes its
//! handle.

use std::collections::BTreeMap;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, TerminateProcess, WaitForSingleObject,
};

use crate::process::child::Status;

/// A child's process id.
pub(in crate::process) type Pid = u32;

/// What `process::interrupt` sends: the number SIGINT has everywhere.
pub(in crate::process) const SIGINT: i32 = 2;
/// What `process::terminate` sends.
pub(in crate::process) const SIGTERM: i32 = 15;
/// What `process::kill` and every end of the program send.
pub(in crate::process) const SIGKILL: i32 = 9;

/// An open child's process.
#[derive(Debug)]
pub(in crate::process) struct Held {
    handle: OwnedHandle,
    /// The signal that ended it, or 0.
    ended_by: AtomicI32,
}

impl Held {
    /// The process's handle, for a wait.
    pub(in crate::process) fn handle(&self) -> &OwnedHandle {
        &self.handle
    }

    /// Whether the process has ended, without waiting.
    ///
    /// # Errors
    ///
    /// The system's error.
    pub(in crate::process) fn exited(&self) -> io::Result<bool> {
        // SAFETY: a live process handle and no timeout.
        match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Ok(false),
        }
    }
}

/// The open children's processes. A leaf lock.
static PROCESSES: Mutex<BTreeMap<Pid, Arc<Held>>> = Mutex::new(BTreeMap::new());

/// Takes a started child's process `handle` and returns its id.
///
/// # Errors
///
/// The system's error.
pub(in crate::process) fn adopt(handle: OwnedHandle) -> io::Result<Pid> {
    // SAFETY: a live process handle.
    let pid = unsafe { GetProcessId(handle.as_raw_handle()) };
    if pid == 0 {
        return Err(io::Error::last_os_error());
    }
    let held = Arc::new(Held {
        handle,
        ended_by: AtomicI32::new(0),
    });
    PROCESSES.lock().insert(pid, held);
    Ok(pid)
}

/// The process of the open child `pid`.
pub(in crate::process) fn held(pid: Pid) -> Option<Arc<Held>> {
    PROCESSES.lock().get(&pid).cloned()
}

/// The exit status of a child that `signal` ended: what a shell on Unix
/// reports for one, and what other programs that watch the child see.
fn status_of(signal: i32) -> u32 {
    128_u32.saturating_add(signal.unsigned_abs())
}

/// Ends the child `pid`, whatever the signal is: Windows has no signals,
/// and a console event reaches a whole group of processes, the program's
/// own included. `Ok` also for a child that has ended.
///
/// # Errors
///
/// The system's error.
pub(in crate::process) fn kill(pid: Pid, signal: i32) -> io::Result<()> {
    let Some(held) = held(pid) else {
        return Ok(());
    };
    if held.exited()? {
        return Ok(());
    }
    // Stored first, so whoever sees the end sees what ended it. The first
    // signal is the one that counts.
    let first = held
        .ended_by
        .compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    let ended_by = if first {
        signal
    } else {
        held.ended_by.load(Ordering::SeqCst)
    };
    // SAFETY: a live process handle, which `held` keeps open.
    if unsafe { TerminateProcess(held.handle.as_raw_handle(), status_of(ended_by)) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // A process that is ending refuses the call.
    if held.exited()? || !first {
        return Ok(());
    }
    held.ended_by.store(0, Ordering::SeqCst);
    Err(error)
}

/// The status of the child `pid`, whose end was seen; closes its handle.
///
/// # Errors
///
/// The system's error.
pub(in crate::process) fn reap(pid: Pid) -> io::Result<Status> {
    let Some(held) = PROCESSES.lock().remove(&pid) else {
        return Err(io::Error::other("the child was reaped elsewhere"));
    };
    let mut code = 0_u32;
    // SAFETY: a live process handle and a live out-parameter.
    if unsafe { GetExitCodeProcess(held.handle.as_raw_handle(), &raw mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let signal = held.ended_by.load(Ordering::SeqCst);
    Ok(if signal != 0 && code == status_of(signal) {
        Status::Signaled(signal)
    } else {
        Status::Exited(i64::from(code))
    })
}

/// Nothing: Windows needs no reaper (module documentation).
pub(in crate::process) fn start_reaper() {}

/// Lets go of the child `pid`, already out of the registry. Never blocks
/// (D-703).
pub(in crate::process) fn hand_over(pid: Pid) {
    PROCESSES.lock().remove(&pid);
}
