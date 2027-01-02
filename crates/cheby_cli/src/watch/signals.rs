//! The system's side of `--watch`: Ctrl-C and SIGTERM for the watcher, and
//! the end of a run (D-3291).
//!
//! On Unix a handler writes the signal to a pipe, which a thread reads. A
//! process that is started gets the default actions back. On Windows the
//! console calls a handler on a thread of its own. A run is there in a
//! process group of its own, which Ctrl-C does not reach, so the watcher
//! alone hears of it and sends the run Ctrl-Break, the one event that can be
//! sent to a group. For `process::until_interrupted` both are SIGINT
//! (D-3153).

pub(super) use sys::{ask_to_end, listen, on_end, prepare};

#[cfg(unix)]
mod sys {
    use std::io::Read as _;
    use std::os::fd::IntoRawFd as _;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::mpsc::Sender;

    use crate::watch::{Event, Stop};

    /// The pipe's writing end, for the handler; -1 before the pipe exists.
    static WRITE_END: AtomicI32 = AtomicI32::new(-1);

    /// Sends [`Event::Stop`] for each SIGINT and SIGTERM from now on. One
    /// that this process ignores, as under `nohup`, stays ignored.
    pub(crate) fn listen(events: &Sender<Event>) -> std::io::Result<()> {
        let (mut read, write) = std::io::pipe()?;
        // Never closed: the handler may run until the process ends.
        WRITE_END.store(write.into_raw_fd(), Ordering::SeqCst);
        let events = events.clone();
        std::thread::Builder::new().spawn(move || {
            let mut byte = [0];
            while read.read_exact(&mut byte).is_ok() {
                let stop = match byte {
                    [0] => Stop::Interrupt,
                    _ => Stop::Terminate,
                };
                if events.send(Event::Stop(stop)).is_err() {
                    return;
                }
            }
        })?;
        install(libc::SIGINT)?;
        install(libc::SIGTERM)
    }

    fn install(signal: libc::c_int) -> std::io::Result<()> {
        // SAFETY: a zeroed `sigaction` is a valid value (no handler, an
        // empty mask, no flags), used as an out-parameter.
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: reads the disposition into `old`, a valid out-parameter; a
        // null new action changes nothing.
        if unsafe { libc::sigaction(signal, std::ptr::null(), &raw mut old) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if old.sa_sigaction == libc::SIG_IGN {
            return Ok(());
        }
        // SAFETY: as above.
        let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
        new.sa_sigaction = handler_address();
        new.sa_flags = libc::SA_RESTART;
        // SAFETY: `new.sa_mask` is a valid `sigset_t` to empty.
        unsafe { libc::sigemptyset(&raw mut new.sa_mask) };
        // SAFETY: `new` is a valid action whose handler is `on_signal`, which
        // is async-signal-safe; the old action is not asked for.
        if unsafe { libc::sigaction(signal, &raw const new, std::ptr::null_mut()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// `on_signal`'s address, as `sigaction` takes it.
    #[expect(
        clippy::as_conversions,
        clippy::fn_to_numeric_cast_any,
        reason = "`sigaction` takes a handler's address as an integer"
    )]
    fn handler_address() -> libc::sighandler_t {
        let handler: extern "C" fn(libc::c_int) = on_signal;
        handler as libc::sighandler_t
    }

    /// Writes which signal came to the pipe. Async-signal-safe: an atomic
    /// load and `write`. `errno` is kept for the code it interrupts.
    extern "C" fn on_signal(signal: libc::c_int) {
        let byte = u8::from(signal != libc::SIGINT);
        let errno = errno_location();
        // SAFETY: this thread's `errno`, valid to read and write.
        let saved = unsafe { *errno };
        // SAFETY: the descriptor is the pipe's writing end, which is never
        // closed, and `byte` is a valid one-byte buffer.
        let _ = unsafe {
            libc::write(
                WRITE_END.load(Ordering::SeqCst),
                (&raw const byte).cast(),
                1,
            )
        };
        // SAFETY: as above.
        unsafe { *errno = saved };
    }

    /// This thread's `errno`.
    #[cfg(target_os = "linux")]
    fn errno_location() -> *mut libc::c_int {
        // SAFETY: returns this thread's `errno`; async-signal-safe.
        unsafe { libc::__errno_location() }
    }

    /// This thread's `errno`.
    #[cfg(not(target_os = "linux"))]
    fn errno_location() -> *mut libc::c_int {
        // SAFETY: returns this thread's `errno`; async-signal-safe.
        unsafe { libc::__error() }
    }

    /// A run needs nothing here: it stays in this process's group, which is
    /// the one that may read from the terminal.
    pub(crate) const fn prepare(_process: &mut Command) {}

    /// Sends SIGTERM to `run`, and says whether that worked.
    pub(crate) fn ask_to_end(run: &Child) -> bool {
        let Ok(pid) = libc::pid_t::try_from(run.id()) else {
            return false;
        };
        // SAFETY: takes no pointer. The child is not reaped while `run` is
        // borrowed and not waited for, so the number is still its own.
        unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
    }

    /// Calls `then` on a thread of its own when `run` has ended. `run` is
    /// left to be waited for, so its number stays its own until then.
    pub(crate) fn on_end(run: &Child, then: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let pid = libc::id_t::from(run.id());
        std::thread::Builder::new().spawn(move || {
            loop {
                // SAFETY: a zeroed `siginfo_t` is a valid out-parameter.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                // SAFETY: `info` is valid to write, and the other arguments
                // are numbers.
                let waited = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid,
                        &raw mut info,
                        libc::WEXITED | libc::WNOWAIT,
                    )
                };
                if waited == 0
                    || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    break;
                }
            }
            then();
        })?;
        Ok(())
    }
}

#[cfg(windows)]
mod sys {
    use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command};
    use std::sync::Mutex;
    use std::sync::mpsc::Sender;

    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, INFINITE, WaitForSingleObject,
    };

    use crate::watch::{Event, Stop};

    /// Where the handler sends its events.
    static EVENTS: Mutex<Option<Sender<Event>>> = Mutex::new(None);

    /// Sends [`Event::Stop`] for each Ctrl-C and Ctrl-Break from now on.
    pub(crate) fn listen(events: &Sender<Event>) -> std::io::Result<()> {
        if let Ok(mut slot) = EVENTS.lock() {
            *slot = Some(events.clone());
        }
        // SAFETY: `on_event` is a handler for the rest of the process.
        if unsafe { SetConsoleCtrlHandler(Some(on_event), 1) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// The handler, on a thread that the system makes for the event: 0
    /// leaves the event to the system's default, which ends the process. The
    /// close of the console reaches the run too.
    unsafe extern "system" fn on_event(event: u32) -> i32 {
        if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            return 0;
        }
        let sent = EVENTS.lock().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|events| events.send(Event::Stop(Stop::Interrupt)).is_ok())
        });
        i32::from(sent)
    }

    /// Gives a run a process group of its own, so that [`ask_to_end`]
    /// reaches it and not this process.
    pub(crate) fn prepare(process: &mut Command) {
        process.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    /// Sends Ctrl-Break to `run`, and says whether that worked. It fails
    /// without a console.
    pub(crate) fn ask_to_end(run: &Child) -> bool {
        // SAFETY: takes no pointer.
        unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, run.id()) != 0 }
    }

    /// Calls `then` on a thread of its own when `run` has ended.
    pub(crate) fn on_end(run: &Child, then: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let process = run.as_handle().try_clone_to_owned()?;
        std::thread::Builder::new().spawn(move || {
            // SAFETY: the handle is open as long as `process` lives.
            unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
            then();
        })?;
        Ok(())
    }
}
