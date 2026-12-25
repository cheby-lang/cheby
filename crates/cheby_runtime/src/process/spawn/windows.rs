//! Starting a child on Windows (D-3152): the search for its program, its
//! environment, the ends of its streams, and the start itself.
//!
//! - **The program** ([`resolve`]): one without `/`, `\` or `:` is searched
//!   in the `PATH` the child gets, and never in the working directory. Each
//!   place is tried with the name as given, if it has an extension, then
//!   with `.com` and `.exe`, as Node and `cmd` do for programs. A `.bat` or
//!   `.cmd` file runs only when its extension is given, through `cmd.exe`,
//!   with the escapes of Rust's `Command`, which refuses an argument that
//!   it cannot escape.
//! - **The arguments** ([`add_argument`]): Windows gives a program one
//!   line, which the program splits itself. Rust's `Command` puts quotes
//!   where C's rules need them. Many programs, those of Unix's tools among
//!   them, also split at line breaks and expand `*`, `?` and other marks of
//!   a shell outside quotes, so an argument with one gets quotes too.
//! - **The environment**: names match without regard to case. A child whose
//!   environment starts empty still gets `SystemRoot`, unless an edit names
//!   it, since Windows's own libraries fail to load without it.
//! - **The handles**: Rust's `Command` gives the child its three streams.
//!   Every other handle of the runtime cannot be inherited, and
//!   [`keep_streams`] sees to the program's own three, which its parent
//!   may have made inheritable: a child whose streams are discarded would
//!   otherwise hold the program's output open.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
    FILE_WRITE_ATTRIBUTES, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

use super::{ChildFd, Spec};
use crate::process::pipes::ProgramEnd;
use crate::process::registry::{self, Pid};

/// An end of a stream that a child gets.
pub(in crate::process) type OwnedEnd = OwnedHandle;

/// Whether two names are one variable: Windows ignores case.
pub(super) fn same_name(one: &OsStr, other: &OsStr) -> bool {
    one.eq_ignore_ascii_case(other)
        || one.to_string_lossy().to_uppercase() == other.to_string_lossy().to_uppercase()
}

/// Adds what a child needs of an environment that started empty (module
/// documentation).
pub(super) fn complete(vars: &mut Vec<(OsString, OsString)>, edits: &[(String, Option<String>)]) {
    let name = OsStr::new("SystemRoot");
    if vars.iter().any(|(known, _)| same_name(known, name))
        || edits
            .iter()
            .any(|(edit, _)| same_name(OsStr::new(edit), name))
    {
        return;
    }
    if let Some(root) = std::env::var_os(name) {
        vars.push((name.to_owned(), root));
    }
}

/// The value of `PATH` in `env`, or the system's own directories.
fn search_path(env: &[(OsString, OsString)]) -> OsString {
    if let Some((_, value)) = env
        .iter()
        .find(|(name, _)| same_name(name, OsStr::new("PATH")))
    {
        return value.clone();
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from("C:\\Windows"));
    let root = Path::new(&root);
    let mut path = root.join("System32").into_os_string();
    path.push(";");
    path.push(root);
    path
}

/// The file that `path` names as a program (module documentation).
fn program_at(path: &Path) -> Option<PathBuf> {
    let with = |extension: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(extension);
        PathBuf::from(name)
    };
    path.extension()
        .map(|_| path.to_path_buf())
        .into_iter()
        .chain([with(".com"), with(".exe")])
        .find(|candidate| fs::metadata(candidate).is_ok_and(|found| found.is_file()))
}

/// The program to run: an absolute path, which `dir` does not change.
///
/// # Errors
///
/// `NotFound` from the search, or the working directory's error.
pub(in crate::process) fn resolve(
    program: &str,
    env: &[(OsString, OsString)],
) -> io::Result<PathBuf> {
    let missing = || io::Error::from(io::ErrorKind::NotFound);
    if program.contains(['/', '\\', ':']) {
        return program_at(&std::path::absolute(program)?).ok_or_else(missing);
    }
    let cwd = std::env::current_dir()?;
    std::env::split_paths(&search_path(env))
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| program_at(&cwd.join(dir).join(program)))
        .ok_or_else(missing)
}

/// Numbers the pipes of the process.
static PIPES: AtomicU64 = AtomicU64::new(0);

/// A new pipe: the child's end, which waits, and the program's, whose
/// operations are overlapped. The program reads it, or writes it.
///
/// Windows's anonymous pipes have no overlapped operations, so it is a
/// named one with one instance. Its name has the process's id, a number and
/// 64 random bits, and the program connects the child's end at once.
///
/// # Errors
///
/// The system's error.
pub(super) fn pipe(program_reads: bool) -> io::Result<(OwnedEnd, ProgramEnd)> {
    let random = getrandom::u64().map_err(io::Error::other)?;
    let name = format!(
        "\\\\.\\pipe\\cheby-{}-{}-{random:016x}",
        std::process::id(),
        PIPES.fetch_add(1, Ordering::Relaxed),
    );
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let access = if program_reads {
        PIPE_ACCESS_INBOUND
    } else {
        PIPE_ACCESS_OUTBOUND
    };
    // SAFETY: `wide` is a NUL-terminated string that outlives the call; no
    // security attributes, so the handle cannot be inherited.
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            access | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 << 10,
            64 << 10,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call made the handle, owned by nothing else.
    let program = unsafe { OwnedHandle::from_raw_handle(handle) };
    // As the ends of `CreatePipe`: a child may ask what it was given.
    let access = if program_reads {
        GENERIC_WRITE | FILE_READ_ATTRIBUTES
    } else {
        GENERIC_READ | FILE_WRITE_ATTRIBUTES
    };
    let child = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(0)
        .open(&name)?;
    Ok((OwnedHandle::from(child), program))
}

/// A copy of the program's stream `stream`, 0 to 2, which no child inherits
/// by itself.
///
/// # Errors
///
/// The system's error.
pub(super) fn duplicate(stream: usize) -> io::Result<OwnedEnd> {
    match stream {
        0 => io::stdin().as_handle().try_clone_to_owned(),
        1 => io::stdout().as_handle().try_clone_to_owned(),
        _ => io::stderr().as_handle().try_clone_to_owned(),
    }
}

/// The null device, opened for writing or for reading.
///
/// # Errors
///
/// The system's error.
pub(super) fn null_device(write: bool) -> io::Result<OwnedEnd> {
    let file = fs::OpenOptions::new()
        .read(!write)
        .write(write)
        .open("NUL")?;
    Ok(OwnedHandle::from(file))
}

/// Opens the temporary file of a child's captured output.
pub(super) fn open_private(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

/// The characters that some programs do not take literally outside quotes.
const MARKS: [char; 14] = [
    '\r', '\n', '\u{b}', '\u{c}', '*', '?', '[', ']', '{', '}', '\'', '~', '@', '`',
];

/// Adds `arg` to `command`, in quotes where Rust would put none although a
/// program may not take it literally (module documentation).
fn add_argument(command: &mut Command, arg: &str) {
    if arg.contains([' ', '\t']) || !arg.contains(MARKS) {
        command.arg(arg);
    } else {
        command.raw_arg(quoted(arg));
    }
}

/// `arg` in quotes, by the rules of Microsoft's C runtime: a backslash is
/// itself, but before a quote, or the closing one, it is written twice.
fn quoted(arg: &str) -> String {
    let mut line = String::from("\"");
    let mut backslashes = 0_usize;
    for char in arg.chars() {
        if char == '\\' {
            backslashes = backslashes.saturating_add(1);
        } else {
            if char == '"' {
                line.push_str(&"\\".repeat(backslashes.saturating_add(1)));
            }
            backslashes = 0;
        }
        line.push(char);
    }
    line.push_str(&"\\".repeat(backslashes));
    line.push('"');
    line
}

/// Whether `path` is a batch file, whose arguments Rust's `Command` escapes
/// for `cmd.exe`.
fn is_batch(path: &Path) -> bool {
    path.extension()
        .is_some_and(|name| name.eq_ignore_ascii_case("bat") || name.eq_ignore_ascii_case("cmd"))
}

/// Keeps the program's own standard streams from every child: one that
/// inherits a stream gets a duplicate (module documentation). A failure, as
/// for a stream that is closed, changes nothing.
fn keep_streams() {
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: only reads the process's handle, and clears its flag.
        unsafe { SetHandleInformation(GetStdHandle(stream), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Starts the child (module documentation): its process id.
///
/// # Errors
///
/// The start's failure; `NotFound` also for a working directory that does
/// not exist.
pub(super) fn start(
    path: &Path,
    spec: &Spec,
    env: &[(OsString, OsString)],
    fds: [&ChildFd; 3],
) -> io::Result<Pid> {
    let to_stdio = |fd: &ChildFd| -> io::Result<Stdio> {
        Ok(match fd {
            ChildFd::Same => Stdio::inherit(),
            ChildFd::Own(fd) => Stdio::from(fd.try_clone()?),
        })
    };
    let [stdin, stdout, stderr] = fds;
    keep_streams();
    let mut command = Command::new(path);
    for arg in &spec.args {
        if is_batch(path) {
            command.arg(arg);
        } else {
            add_argument(&mut command, arg);
        }
    }
    command
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(to_stdio(stdin)?)
        .stdout(to_stdio(stdout)?)
        .stderr(to_stdio(stderr)?);
    if let Some(dir) = &spec.dir {
        if !fs::metadata(dir)?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        command.current_dir(dir);
    }
    registry::adopt(OwnedHandle::from(command.spawn()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D-3152: a backslash is doubled only before a quote.
    #[test]
    fn process_windows_arguments_are_quoted_by_the_rules_of_c() {
        for (arg, line) in [
            ("*", r#""*""#),
            (r"a\b*", r#""a\b*""#),
            (r"*\", r#""*\\""#),
            (r#"*"x"#, r#""*\"x""#),
            (r#"*\"x"#, r#""*\\\"x""#),
            ("a\nb", "\"a\nb\""),
        ] {
            assert_eq!(quoted(arg), line, "{arg}");
        }
    }
}
