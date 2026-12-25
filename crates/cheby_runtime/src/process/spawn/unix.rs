//! Starting a child on Unix: the search for its program, the pipes'
//! descriptors, and `posix_spawn` or `fork` and `exec` (`spawn.rs`).

use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{ChildFd, Spec};
use crate::process::pipes::ProgramEnd;
use crate::process::registry::Pid;

/// An end of a stream that a child gets.
pub(in crate::process) type OwnedEnd = OwnedFd;

/// Whether two names are one variable.
pub(super) fn same_name(one: &OsStr, other: &OsStr) -> bool {
    one == other
}

/// Adds nothing: a child of an empty environment gets none.
pub(super) fn complete(_: &mut Vec<(OsString, OsString)>, _: &[(String, Option<String>)]) {}

/// A new pipe: the child's end, which blocks, and the program's, which does
/// not. The program reads it, or writes it.
///
/// # Errors
///
/// The system's error.
pub(super) fn pipe(program_reads: bool) -> io::Result<(OwnedEnd, ProgramEnd)> {
    let (read, write) = raw_pipe()?;
    let (child, program) = if program_reads {
        (write, read)
    } else {
        (read, write)
    };
    set_nonblocking(&program)?;
    Ok((child, program))
}

/// Opens the temporary file of a child's captured output, with mode 0600.
pub(super) fn open_private(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// The `PATH` searched when the child gets none, as `execvp` has it.
const DEFAULT_PATH: &str = "/usr/bin:/bin";

/// The program to run: a path the program's own working directory does
/// not change (module documentation).
///
/// # Errors
///
/// `NotFound` or `PermissionDenied` from the search, or the working
/// directory's error.
pub(in crate::process) fn resolve(
    program: &str,
    env: &[(OsString, OsString)],
) -> io::Result<PathBuf> {
    if program.starts_with('/') {
        return Ok(PathBuf::from(program));
    }
    let cwd = std::env::current_dir()?;
    if program.contains('/') {
        return Ok(cwd.join(program));
    }
    let search = env
        .iter()
        .find(|(name, _)| name.as_os_str() == OsStr::new("PATH"))
        .map_or_else(|| OsString::from(DEFAULT_PATH), |(_, value)| value.clone());
    let mut denied = false;
    for dir in search.as_bytes().split(|&byte| byte == b':') {
        let dir = if dir.is_empty() {
            Path::new(".")
        } else {
            Path::new(OsStr::from_bytes(dir))
        };
        let candidate = cwd.join(dir).join(program);
        if fs::metadata(&candidate).is_ok_and(|found| found.is_file()) {
            if executable(&candidate) {
                return Ok(candidate);
            }
            denied = true;
        }
    }
    Err(io::Error::from(if denied {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::NotFound
    }))
}

/// Whether the program may execute `path`.
fn executable(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// A new pipe, both ends close-on-exec and blocking: `(read, write)`.
fn raw_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds: [libc::c_int; 2] = [-1, -1];
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: `fds` holds the two descriptors the call writes.
    let made = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    // SAFETY: as above.
    let made = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if made != 0 {
        return Err(io::Error::last_os_error());
    }
    let [read, write] = fds;
    // SAFETY: the call made both descriptors, owned by nothing else.
    let ends = unsafe { (OwnedFd::from_raw_fd(read), OwnedFd::from_raw_fd(write)) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // Not atomic: only this platform's `posix_spawn` with
        // `POSIX_SPAWN_CLOEXEC_DEFAULT` starts children (module
        // documentation).
        set_cloexec(&ends.0)?;
        set_cloexec(&ends.1)?;
    }
    Ok(ends)
}

/// Sets `FD_CLOEXEC` on `fd`.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(in crate::process) fn set_cloexec(fd: &impl AsRawFd) -> io::Result<()> {
    // SAFETY: `fcntl` on a live descriptor, with no pointer.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Sets `O_NONBLOCK` on `fd`, the program's end of a pipe.
fn set_nonblocking(fd: &OwnedFd) -> io::Result<()> {
    let raw = fd.as_raw_fd();
    // SAFETY: `fcntl` on a live descriptor, with no pointer.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    // SAFETY: as above.
    if flags == -1 || unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A close-on-exec copy of the program's descriptor `stream`, 0 to 2.
pub(super) fn duplicate(stream: usize) -> io::Result<OwnedEnd> {
    let raw = libc::c_int::try_from(stream).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: `fcntl` with no pointer; a bad descriptor fails.
    let copy = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 3) };
    if copy == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call made `copy`, owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

/// The null device, opened for writing or for reading.
pub(super) fn null_device(write: bool) -> io::Result<OwnedFd> {
    let file = fs::OpenOptions::new()
        .read(!write)
        .write(write)
        .open("/dev/null")?;
    Ok(OwnedFd::from(file))
}

/// The arguments and the environment as C strings: `argv` starts with the
/// program as given.
#[cfg(target_vendor = "apple")]
fn c_strings(
    spec: &Spec,
    env: &[(OsString, OsString)],
) -> io::Result<(Vec<CString>, Vec<CString>)> {
    let invalid = |_| io::Error::from(io::ErrorKind::InvalidInput);
    let argv = std::iter::once(&spec.program)
        .chain(&spec.args)
        .map(|arg| CString::new(arg.as_bytes()).map_err(invalid))
        .collect::<io::Result<Vec<_>>>()?;
    let envp = env
        .iter()
        .map(|(name, value)| {
            let mut entry = name.as_bytes().to_vec();
            entry.push(b'=');
            entry.extend_from_slice(value.as_bytes());
            CString::new(entry).map_err(invalid)
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok((argv, envp))
}

/// A null-terminated array of pointers to `strings`, valid while they
/// live.
#[cfg(target_vendor = "apple")]
fn pointers(strings: &[CString]) -> Vec<*mut libc::c_char> {
    strings
        .iter()
        .map(|text| text.as_ptr().cast_mut())
        .chain(std::iter::once(std::ptr::null_mut()))
        .collect()
}

#[cfg(target_vendor = "apple")]
unsafe extern "C" {
    /// Apple's file action that keeps a descriptor in a child started with
    /// `POSIX_SPAWN_CLOEXEC_DEFAULT` (`<spawn.h>`, macOS 10.7).
    fn posix_spawn_file_actions_addinherit_np(
        actions: *mut libc::posix_spawn_file_actions_t,
        fd: libc::c_int,
    ) -> libc::c_int;
}

/// The result of a `posix_spawn` family call: 0 or the error number.
#[cfg(target_vendor = "apple")]
fn spawn_call(code: libc::c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

/// The file actions and attributes of one `posix_spawn`, destroyed on
/// drop.
#[cfg(target_vendor = "apple")]
struct SpawnSetup {
    actions: libc::posix_spawn_file_actions_t,
    attr: libc::posix_spawnattr_t,
}

#[cfg(target_vendor = "apple")]
impl Drop for SpawnSetup {
    fn drop(&mut self) {
        // SAFETY: both were initialized by `SpawnSetup::new` and are
        // destroyed once, here.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&raw mut self.actions);
            libc::posix_spawnattr_destroy(&raw mut self.attr);
        }
    }
}

#[cfg(target_vendor = "apple")]
impl SpawnSetup {
    /// Initialized actions and attributes.
    fn new() -> io::Result<Self> {
        let mut actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        // SAFETY: `actions` is a live slot the call initializes.
        spawn_call(unsafe { libc::posix_spawn_file_actions_init(&raw mut actions) })?;
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        // SAFETY: `attr` is a live slot the call initializes.
        if let Err(error) = spawn_call(unsafe { libc::posix_spawnattr_init(&raw mut attr) }) {
            // SAFETY: initialized above, destroyed once.
            unsafe { libc::posix_spawn_file_actions_destroy(&raw mut actions) };
            return Err(error);
        }
        Ok(Self { actions, attr })
    }
}

/// Starts the child (module documentation): its process id.
#[cfg(target_vendor = "apple")]
pub(super) fn start(
    path: &Path,
    spec: &Spec,
    env: &[(OsString, OsString)],
    fds: [&ChildFd; 3],
) -> io::Result<Pid> {
    let (argv, envp) = c_strings(spec, env)?;
    let invalid = |_| io::Error::from(io::ErrorKind::InvalidInput);
    let path = CString::new(path.as_os_str().as_bytes()).map_err(invalid)?;
    let dir = spec
        .dir
        .as_ref()
        .map(|dir| CString::new(dir.as_bytes()).map_err(invalid))
        .transpose()?;
    let mut setup = SpawnSetup::new()?;
    let flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT
        | libc::POSIX_SPAWN_SETSIGMASK
        | libc::POSIX_SPAWN_SETSIGDEF;
    let flags = libc::c_short::try_from(flags).map_err(|_| io::Error::other("spawn flags"))?;
    // SAFETY: the attributes and actions are initialized and live; the
    // signal sets are live locals the calls read; every descriptor named is
    // live until the spawn returns; every string outlives the spawn.
    unsafe {
        spawn_call(libc::posix_spawnattr_setflags(&raw mut setup.attr, flags))?;
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut mask);
        spawn_call(libc::posix_spawnattr_setsigmask(
            &raw mut setup.attr,
            &raw const mask,
        ))?;
        let mut defaults: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut defaults);
        libc::sigaddset(&raw mut defaults, libc::SIGPIPE);
        spawn_call(libc::posix_spawnattr_setsigdefault(
            &raw mut setup.attr,
            &raw const defaults,
        ))?;
        for (target, fd) in (0..).zip(fds) {
            spawn_call(match fd {
                ChildFd::Same => {
                    posix_spawn_file_actions_addinherit_np(&raw mut setup.actions, target)
                }
                ChildFd::Own(fd) => libc::posix_spawn_file_actions_adddup2(
                    &raw mut setup.actions,
                    fd.as_raw_fd(),
                    target,
                ),
            })?;
        }
        if let Some(dir) = &dir {
            spawn_call(libc::posix_spawn_file_actions_addchdir_np(
                &raw mut setup.actions,
                dir.as_ptr(),
            ))?;
        }
        let arg_ptrs = pointers(&argv);
        let envp = pointers(&envp);
        let mut pid: Pid = 0;
        let started = spawn_call(libc::posix_spawn(
            &raw mut pid,
            path.as_ptr(),
            &raw const setup.actions,
            &raw const setup.attr,
            arg_ptrs.as_ptr(),
            envp.as_ptr(),
        ));
        match started {
            // D-1926: a file the system refuses to execute, such as a
            // script without `#!`, runs through `/bin/sh` with its path and
            // arguments, as glibc's `execvp` does: `/bin/sh path args...`.
            Err(error) if error.raw_os_error() == Some(libc::ENOEXEC) => {
                let shell = c"/bin/sh";
                let script: Vec<CString> = [shell.to_owned(), path]
                    .into_iter()
                    .chain(argv.iter().skip(1).cloned())
                    .collect();
                let script = pointers(&script);
                spawn_call(libc::posix_spawn(
                    &raw mut pid,
                    shell.as_ptr(),
                    &raw const setup.actions,
                    &raw const setup.attr,
                    script.as_ptr(),
                    envp.as_ptr(),
                ))?;
            }
            other => other?,
        }
        Ok(pid)
    }
}

/// The child's step before `exec` on Linux (D-1923): marks every
/// descriptor from 3 up close-on-exec with `close_range`, so descriptors
/// that foreign code opened without the flag stay out of the child. Any
/// failure, `ENOSYS` and `EINVAL` before Linux 5.11 among them, is that
/// fallback: only the runtime's descriptors, all close-on-exec, are kept
/// out, and the start goes on. Async-signal-safe: one system call.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the signature `CommandExt::pre_exec` takes"
)]
fn close_on_exec_from_3() -> io::Result<()> {
    let first: libc::c_uint = 3;
    // SAFETY: `close_range` takes three integers and touches no memory of
    // the caller.
    let _ = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            first,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    Ok(())
}

/// Starts the child (module documentation): its process id.
#[cfg(not(target_vendor = "apple"))]
pub(super) fn start(
    path: &Path,
    spec: &Spec,
    env: &[(OsString, OsString)],
    fds: [&ChildFd; 3],
) -> io::Result<Pid> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let to_stdio = |fd: &ChildFd| -> io::Result<Stdio> {
        Ok(match fd {
            ChildFd::Same => Stdio::inherit(),
            ChildFd::Own(fd) => Stdio::from(fd.try_clone()?),
        })
    };
    let [stdin, stdout, stderr] = fds;
    let mut command = Command::new(path);
    command
        .arg0(&spec.program)
        .args(&spec.args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(to_stdio(stdin)?)
        .stdout(to_stdio(stdout)?)
        .stderr(to_stdio(stderr)?);
    if let Some(dir) = &spec.dir {
        command.current_dir(dir);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the hook runs in the child between `fork` and `exec` and
    // makes one raw system call, which is async-signal-safe, and reads
    // `errno`; it allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(close_on_exec_from_3);
    }
    let child = command.spawn()?;
    Pid::try_from(child.id()).map_err(|_| io::Error::other("the child's id"))
}
