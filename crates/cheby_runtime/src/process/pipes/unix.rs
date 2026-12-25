//! The program's end of a child's pipe on Unix: a non-blocking descriptor on
//! the poller (`pipes.rs`).

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};

use mio::unix::SourceFd;

use crate::sched::Shared;
use crate::sched::io::{Direction, IoHandle};

/// The program's end of a pipe, non-blocking, not yet on the poller.
pub(in crate::process) type ProgramEnd = OwnedFd;

/// The owner of a pipe's descriptor: it deregisters the descriptor from the
/// poller, then closes it, when the last reference goes. A system call holds
/// a reference while it runs.
#[derive(Debug)]
pub(super) struct PipeFd {
    file: fs::File,
    /// The descriptor's entry on the poller, for the deregistration.
    io: IoHandle,
}

impl Drop for PipeFd {
    fn drop(&mut self) {
        // Then `file` drops, which closes the descriptor.
        let raw = self.file.as_raw_fd();
        self.io.deregister(&mut SourceFd(&raw));
    }
}

impl PipeFd {
    /// Registers `end` on `runtime`'s poller for `dir`; also the entry a
    /// fiber waits on.
    ///
    /// # Errors
    ///
    /// The registration's error; `end` is then closed.
    pub(super) fn register(
        runtime: &Shared,
        end: ProgramEnd,
        dir: Direction,
    ) -> io::Result<(IoHandle, Self)> {
        let raw = end.as_raw_fd();
        let interest = match dir {
            Direction::Read => mio::Interest::READABLE,
            Direction::Write => mio::Interest::WRITABLE,
        };
        let io = IoHandle::register_for(runtime, &mut SourceFd(&raw), interest)?;
        let owner = Self {
            file: fs::File::from(end),
            io: io.share(),
        };
        Ok((io, owner))
    }

    /// One `read`.
    ///
    /// # Errors
    ///
    /// The system's error.
    pub(super) fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(out)
    }

    /// One `write`.
    ///
    /// # Errors
    ///
    /// The system's error.
    pub(super) fn write(&self, data: &[u8]) -> io::Result<usize> {
        (&self.file).write(data)
    }
}
