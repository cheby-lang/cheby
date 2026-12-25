//! A child's end on the poller, on Windows (D-3152): the system's thread
//! pool waits on the process handle and delivers the end to the child's
//! entry (`IoHandle::deliver`), as the poll's dispatch delivers a socket's
//! readiness.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;

use windows_sys::Win32::System::Threading::{
    CloseThreadpoolWait, CreateThreadpoolWait, PTP_CALLBACK_INSTANCE, PTP_WAIT, SetThreadpoolWait,
    WaitForThreadpoolWaitCallbacks,
};

use crate::process::error::ProcError;
use crate::process::registry::{self, Held, Pid};
use crate::sched::Shared;
use crate::sched::io::{Direction, IoHandle};

/// The process whose end is waited for, not yet on the poller.
#[derive(Debug)]
pub(in crate::process) struct ExitEvent(Arc<Held>);

/// The process of the child `pid`.
///
/// # Errors
///
/// None on Windows: the start holds the process's handle.
#[expect(clippy::unnecessary_wraps, reason = "the Unix signature")]
pub(super) fn open_exit(pid: Pid) -> Result<Option<ExitEvent>, ProcError> {
    Ok(registry::held(pid).map(ExitEvent))
}

/// A child's end on the poller.
#[derive(Debug)]
pub(super) struct ExitWatch {
    held: Arc<Held>,
    io: IoHandle,
    wait: PTP_WAIT,
    /// The callback's own handle on the entry, a `Box<IoHandle>`.
    context: *mut IoHandle,
}

// SAFETY: `wait` and `context` are used by the thread pool, whose functions
// any thread may call, and by `Drop`; the callback only shares `context`.
unsafe impl Send for ExitWatch {}
// SAFETY: as above: nothing changes either through a shared reference.
unsafe impl Sync for ExitWatch {}

/// The thread pool's callback: the process has ended.
unsafe extern "system" fn ended(
    _: PTP_CALLBACK_INSTANCE,
    context: *mut c_void,
    _: PTP_WAIT,
    _: u32,
) {
    // SAFETY: `context` is the watch's `Box<IoHandle>`, which `Drop` frees
    // only once no callback runs.
    let io = unsafe { &*context.cast::<IoHandle>() };
    io.deliver(Direction::Read);
}

impl ExitWatch {
    /// Puts `event` on `runtime`'s poller.
    ///
    /// # Errors
    ///
    /// The registration's or the system's error.
    pub(super) fn new(runtime: &Shared, event: ExitEvent) -> io::Result<Self> {
        let io = IoHandle::register_foreign(runtime)?;
        let context = Box::into_raw(Box::new(io.share()));
        // SAFETY: `ended` reads `context`, which lives until `Drop` has
        // waited for the callbacks.
        let wait = unsafe { CreateThreadpoolWait(Some(ended), context.cast(), std::ptr::null()) };
        if wait == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: made by `Box::into_raw` above; no callback has it.
            drop(unsafe { Box::from_raw(context) });
            io.deregister_foreign();
            return Err(error);
        }
        let watch = Self {
            held: event.0,
            io,
            wait,
            context,
        };
        // SAFETY: a live wait object and a live process handle, which
        // `held` keeps open until `Drop`; no timeout.
        unsafe {
            SetThreadpoolWait(
                watch.wait,
                watch.held.handle().as_raw_handle(),
                std::ptr::null(),
            );
        }
        Ok(watch)
    }

    /// The entry a fiber waits on.
    pub(super) fn io(&self) -> &IoHandle {
        &self.io
    }

    /// Whether the child has ended, without waiting.
    ///
    /// # Errors
    ///
    /// The system's error.
    pub(super) fn exited(&self) -> io::Result<bool> {
        self.held.exited()
    }
}

impl Drop for ExitWatch {
    fn drop(&mut self) {
        // SAFETY: a live wait object: the first call stops it, the second
        // waits for a callback that runs, which only wakes a fiber, and the
        // third frees it. No callback has `context` after that.
        unsafe {
            SetThreadpoolWait(self.wait, std::ptr::null_mut(), std::ptr::null());
            WaitForThreadpoolWaitCallbacks(self.wait, 1);
            CloseThreadpoolWait(self.wait);
            drop(Box::from_raw(self.context));
        }
        self.io.deregister_foreign();
    }
}
