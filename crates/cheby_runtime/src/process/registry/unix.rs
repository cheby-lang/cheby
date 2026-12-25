//! Processes on Unix: `kill`, `waitpid` and the reaper's thread
//! (`registry.rs`).

use std::io;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use parking_lot::Mutex;

use crate::process::child::Status;

/// A child's process id.
pub(in crate::process) type Pid = libc::pid_t;

pub(in crate::process) use libc::{SIGINT, SIGKILL, SIGTERM};

/// Sends `signal` to the child `pid`, which is not reaped, so the id names
/// it, running or a zombie: `Ok` also for a child that has ended.
///
/// # Errors
///
/// `kill`'s error.
pub(in crate::process) fn kill(pid: Pid, signal: i32) -> io::Result<()> {
    // SAFETY: `kill` has no memory effects; the caller names a child that
    // is not reaped.
    if unsafe { libc::kill(pid, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}

/// Reaps the child `pid`, whose end was seen, so it returns at once.
///
/// # Errors
///
/// `waitpid`'s error, `ECHILD` when the child was reaped elsewhere.
pub(in crate::process) fn reap(pid: Pid) -> io::Result<Status> {
    let raw = wait_blocking(pid)?;
    Ok(if libc::WIFSIGNALED(raw) {
        Status::Signaled(libc::WTERMSIG(raw))
    } else {
        Status::Exited(i64::from(libc::WEXITSTATUS(raw)))
    })
}

/// The reaper's channel, once its thread started; `None` when the thread
/// could not start, and handed-over children then stay zombies.
static REAPER: OnceLock<Option<Sender<Pid>>> = OnceLock::new();

/// Starts the reaper's thread unless it runs: called before a child
/// starts, so that a finalizer only ever sends to it.
pub(in crate::process) fn start_reaper() {
    let _ = reaper();
}

/// The reaper's channel, starting its thread the first time.
fn reaper() -> Option<&'static Sender<Pid>> {
    REAPER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Pid>();
            std::thread::Builder::new()
                .name("cheby-reaper".to_owned())
                .spawn(move || reap_handed(&receiver))
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

/// The shortest sleep of the reaper while children are left.
const REAP_FIRST: Duration = Duration::from_millis(10);

/// The longest one.
const REAP_LAST: Duration = Duration::from_secs(1);

/// The reaper's loop (module documentation): ends when every sender is
/// gone, which never happens in a running program.
fn reap_handed(receiver: &Receiver<Pid>) {
    let mut left: Vec<Pid> = Vec::new();
    let mut pause = REAP_FIRST;
    loop {
        let next = if left.is_empty() {
            receiver.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            receiver.recv_timeout(pause)
        };
        match next {
            Ok(pid) => {
                left.push(pid);
                pause = REAP_FIRST;
            }
            Err(RecvTimeoutError::Timeout) => pause = pause.saturating_mul(2).min(REAP_LAST),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(pid) = receiver.try_recv() {
            left.push(pid);
        }
        left.retain(|&pid| !reaped_now(pid));
    }
}

/// Reaps `pid` if it has exited, without waiting; true when it is gone,
/// reaped here or elsewhere (`ECHILD`).
fn reaped_now(pid: Pid) -> bool {
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `status` is a live `c_int` the call writes.
        let reaped = unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) };
        if reaped == pid {
            return true;
        }
        if reaped == 0 {
            return false;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return true;
        }
    }
}

/// Gives the child `pid`, already out of the registry, to the reaper.
/// Never blocks (D-703).
pub(in crate::process) fn hand_over(pid: Pid) {
    if let Some(sender) = reaper() {
        let _ = sender.send(pid);
    }
}

/// Waits for the child `pid` and reaps it: its raw wait status. Called
/// only once the child exited or was killed.
///
/// # Errors
///
/// `waitpid`'s error, `ECHILD` when the child was reaped elsewhere.
fn wait_blocking(pid: Pid) -> io::Result<libc::c_int> {
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `status` is a live `c_int` the call writes.
        let reaped = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        if reaped == pid {
            return Ok(status);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Whether SIGCHLD's action was checked (D-1927); tests clear it.
static SIGCHLD_CHECKED: Mutex<bool> = Mutex::new(false);

/// D-1927: before the process's first child starts, sets SIGCHLD's action
/// back to the default when the program inherited it as "ignore", so the
/// system keeps each child until it is reaped, and children get the
/// default action. A program that starts no child keeps what it inherited.
pub(in crate::process) fn default_ignored_sigchld() {
    let mut checked = SIGCHLD_CHECKED.lock();
    if *checked {
        return;
    }
    *checked = true;
    // SAFETY: a zeroed `sigaction` is valid; the first call only reads the
    // action into it, the second sets the default action, with no handler
    // and no pointer kept.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(libc::SIGCHLD, std::ptr::null(), &raw mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
        {
            let mut default: libc::sigaction = std::mem::zeroed();
            default.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&raw mut default.sa_mask);
            libc::sigaction(libc::SIGCHLD, &raw const default, std::ptr::null_mut());
        }
    }
}

/// Lets [`default_ignored_sigchld`] check again (for tests).
#[cfg(test)]
pub(in crate::process) fn check_sigchld_again() {
    *SIGCHLD_CHECKED.lock() = false;
}
