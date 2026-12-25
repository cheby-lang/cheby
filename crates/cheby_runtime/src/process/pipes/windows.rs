//! The program's end of a child's pipe on Windows (D-3152): a named pipe
//! whose reads and writes are overlapped, one at a time, each finished by
//! the system's thread pool, which delivers the direction's readiness to
//! the pipe's entry (`IoHandle::deliver`).
//!
//! - **A read** starts a read into a buffer of its own and would block
//!   until that ends. A cancelled read leaves it running, and the next read
//!   takes its bytes.
//! - **A write** starts a write of a copy of its bytes, at most 64 KiB, and
//!   would block until that ends, so it reports the bytes the pipe took and
//!   a reading end that closed. A cancelled write leaves its last piece
//!   running, as a prefix that was written, and the next write waits for it
//!   first ([`PipeFd::begin_write`]).
//! - **The memory** of an operation, its `OVERLAPPED` and its buffer, is a
//!   box that the system owns while the operation runs. Its callback takes
//!   the box back, also for an operation that a close cancelled, so a close
//!   never waits.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Arc;

use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
    GetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, PTP_CALLBACK_INSTANCE, PTP_IO,
    StartThreadpoolIo,
};

use crate::net::BLOCK;
use crate::sched::Shared;
use crate::sched::io::{Direction, IoHandle};

/// The program's end of a pipe, not yet on the poller.
pub(in crate::process) type ProgramEnd = OwnedHandle;

/// One read or write that the system runs. The `OVERLAPPED` comes first:
/// its address is the operation's.
#[repr(C)]
struct Operation {
    overlapped: OVERLAPPED,
    buffer: Vec<u8>,
    pipe: Arc<Shared_>,
}

/// Where a pipe's one operation is.
enum State {
    /// None runs.
    Idle,
    /// The system runs one.
    Running,
    /// It ended: its buffer, how many bytes of it were read or written, and
    /// from where a read's bytes are not yet given out.
    Done {
        buffer: Vec<u8>,
        count: usize,
        from: usize,
    },
    /// It failed with this code of the system's.
    Failed(u32),
}

/// What the owner of a pipe and its operation share. The last of them
/// closes the handle.
struct Shared_ {
    /// `None` only while dropping.
    handle: Option<OwnedHandle>,
    io: IoHandle,
    dir: Direction,
    pool: PTP_IO,
    state: Mutex<PipeState>,
}

/// What a pipe's lock guards. A leaf lock.
struct PipeState {
    state: State,
    /// The operation belongs to a write that was cancelled.
    left_over: bool,
}

// SAFETY: `pool` is the thread pool's object, whose functions any thread
// may call; everything else is `Send` and `Sync`.
unsafe impl Send for Shared_ {}
// SAFETY: as above.
unsafe impl Sync for Shared_ {}

impl Drop for Shared_ {
    fn drop(&mut self) {
        drop(self.handle.take());
        // SAFETY: made by `CreateThreadpoolIo` and closed once. No operation
        // runs, since each holds a reference; the callback that may be
        // dropping the last one keeps the object until it returns.
        unsafe { CloseThreadpoolIo(self.pool) };
    }
}

/// The thread pool's callback: an operation ended.
unsafe extern "system" fn ended(
    _: PTP_CALLBACK_INSTANCE,
    _: *mut c_void,
    overlapped: *mut c_void,
    result: u32,
    count: usize,
    _: PTP_IO,
) {
    // SAFETY: the address `Shared_::start` gave the system, of a box that
    // nobody else has; the operation has ended.
    let operation = unsafe { Box::from_raw(overlapped.cast::<Operation>()) };
    let Operation { buffer, pipe, .. } = *operation;
    pipe.state.lock().state = if result == 0 {
        State::Done {
            buffer,
            count,
            from: 0,
        }
    } else {
        State::Failed(result)
    };
    pipe.io.deliver(pipe.dir);
}

impl Shared_ {
    /// Starts a read into, or a write of, `buffer`; the caller holds the
    /// lock of `state`, which is idle.
    fn start(self: &Arc<Self>, state: &mut PipeState, buffer: Vec<u8>) {
        let Some(handle) = &self.handle else {
            return;
        };
        let handle = handle.as_raw_handle();
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        let operation = Box::into_raw(Box::new(Operation {
            overlapped: OVERLAPPED::default(),
            buffer,
            pipe: Arc::clone(self),
        }));
        state.state = State::Running;
        // SAFETY: the box is live, and the system's until the callback. Its
        // buffer has `length` bytes and is not moved: only the box's owner
        // could, which is the callback.
        let started = unsafe {
            StartThreadpoolIo(self.pool);
            let overlapped = &raw mut (*operation).overlapped;
            match self.dir {
                Direction::Read => {
                    let buffer = (*operation).buffer.as_mut_ptr();
                    ReadFile(handle, buffer, length, std::ptr::null_mut(), overlapped)
                }
                Direction::Write => {
                    let buffer = (*operation).buffer.as_ptr();
                    WriteFile(handle, buffer, length, std::ptr::null_mut(), overlapped)
                }
            }
        };
        if started != 0 {
            // It may have ended, and its callback comes all the same.
            return;
        }
        // SAFETY: reads this thread's last error.
        let error = unsafe { GetLastError() };
        if error == ERROR_IO_PENDING {
            return;
        }
        // SAFETY: the system refused the operation, so no callback comes and
        // the box is this function's again.
        unsafe {
            CancelThreadpoolIo(self.pool);
            drop(Box::from_raw(operation));
        }
        state.state = State::Failed(error);
    }
}

/// Whether `error` means that the other end of the pipe is closed.
const fn is_closed_end(error: u32) -> bool {
    matches!(
        error,
        ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED | ERROR_HANDLE_EOF
    )
}

/// The error of the system's code `error`.
fn error_of(error: u32) -> io::Error {
    if is_closed_end(error) {
        io::ErrorKind::BrokenPipe.into()
    } else {
        io::Error::from_raw_os_error(error.cast_signed())
    }
}

/// The owner of a pipe's program end: dropping it cancels the operation
/// that runs and closes the handle, which the end of that operation does
/// when there is one.
pub(super) struct PipeFd(Arc<Shared_>);

impl std::fmt::Debug for PipeFd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipeFd").finish_non_exhaustive()
    }
}

impl Drop for PipeFd {
    fn drop(&mut self) {
        self.0.io.deregister_foreign();
        if let Some(handle) = &self.0.handle {
            // SAFETY: a live handle; every operation on it is cancelled, and
            // the callback takes each back.
            unsafe { CancelIoEx(handle.as_raw_handle(), std::ptr::null()) };
        }
    }
}

impl PipeFd {
    /// Puts `end` on `runtime`'s poller for `dir`; also the entry a fiber
    /// waits on.
    ///
    /// # Errors
    ///
    /// The registration's or the system's error; `end` is then closed.
    pub(super) fn register(
        runtime: &Shared,
        end: ProgramEnd,
        dir: Direction,
    ) -> io::Result<(IoHandle, Self)> {
        let io = IoHandle::register_foreign(runtime)?;
        // SAFETY: a live handle opened for overlapped operations, on no
        // other completion port; `ended` takes no context.
        let pool = unsafe {
            CreateThreadpoolIo(
                end.as_raw_handle(),
                Some(ended),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if pool == 0 {
            let error = io::Error::last_os_error();
            io.deregister_foreign();
            return Err(error);
        }
        let shared = Arc::new(Shared_ {
            handle: Some(end),
            io: io.share(),
            dir,
            pool,
            state: Mutex::new(PipeState {
                state: State::Idle,
                left_over: false,
            }),
        });
        Ok((io, Self(shared)))
    }

    /// Reads at least one byte into `out`, or 0 at the end of the stream.
    ///
    /// # Errors
    ///
    /// `WouldBlock` while the read runs, or the read's failure.
    pub(super) fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        let mut state = self.0.state.lock();
        loop {
            match &mut state.state {
                State::Running => return Err(io::ErrorKind::WouldBlock.into()),
                State::Done {
                    buffer,
                    count,
                    from,
                } => {
                    let left = buffer.get(*from..*count).unwrap_or_default();
                    let taken = left.len().min(out.len());
                    if let (Some(to), Some(bytes)) = (out.get_mut(..taken), left.get(..taken)) {
                        to.copy_from_slice(bytes);
                    }
                    *from = from.saturating_add(taken);
                    if *from >= *count {
                        state.state = State::Idle;
                    }
                    // A write of no bytes at the other end is not the end.
                    if taken > 0 || out.is_empty() {
                        return Ok(taken);
                    }
                }
                // The end stays: a later read finds it again.
                State::Failed(error) if is_closed_end(*error) => return Ok(0),
                State::Failed(error) => {
                    let error = error_of(*error);
                    state.state = State::Idle;
                    return Err(error);
                }
                State::Idle => self.0.start(&mut state, vec![0; BLOCK]),
            }
        }
    }

    /// Begins a write of `write_bytes`: what an earlier, cancelled one left
    /// running is not this one's.
    pub(super) fn begin_write(&self) {
        let mut state = self.0.state.lock();
        state.left_over = !matches!(state.state, State::Idle);
    }

    /// Writes at least one byte of `data`, which is not empty, and says how
    /// many the pipe took.
    ///
    /// # Errors
    ///
    /// `WouldBlock` while the write runs, or the write's failure,
    /// `BrokenPipe` once the reading end is closed.
    pub(super) fn write(&self, data: &[u8]) -> io::Result<usize> {
        let mut state = self.0.state.lock();
        loop {
            match &state.state {
                State::Running => return Err(io::ErrorKind::WouldBlock.into()),
                State::Done { count, .. } => {
                    let count = *count;
                    state.state = State::Idle;
                    if !std::mem::take(&mut state.left_over) {
                        return Ok(count);
                    }
                }
                State::Failed(error) => {
                    let error = error_of(*error);
                    state.state = State::Idle;
                    state.left_over = false;
                    return Err(error);
                }
                State::Idle => {
                    let piece = data.get(..data.len().min(BLOCK)).unwrap_or_default();
                    self.0.start(&mut state, piece.to_vec());
                }
            }
        }
    }
}
