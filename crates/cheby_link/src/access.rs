//! Owners and access lists of directories on Windows, where Unix has a user
//! id and a mode (D-3171, D-3172): who can write a directory, a directory that
//! only its user can write, and whether a process is still there.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, LocalFree, STILL_ACTIVE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
    INHERIT_ONLY_ACE, LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TokenOwner, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The identities that can change any file anyway, the system, the
/// administrators and Windows's installer, and the two that stand for the
/// owner of the object.
const TRUSTED: [&str; 5] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    "S-1-3-0",
    "S-1-3-4",
];

/// How the identities of packaged apps and of their capabilities start. An
/// entry for one lets a sandboxed app in only where its user may go too, so it
/// lets no other user write. Windows puts such entries on the directories of a
/// profile.
const APPS: [&str; 2] = ["S-1-15-2-", "S-1-15-3-"];

/// The rights that let an identity put a file into a directory, take one
/// out, or give itself those rights: `FILE_WRITE_DATA`, `FILE_APPEND_DATA`,
/// `FILE_DELETE_CHILD`, `DELETE`, `WRITE_DAC`, `WRITE_OWNER`, `GENERIC_WRITE`
/// and `GENERIC_ALL`.
const WRITES: u32 = 0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x4000_0000 | 0x1000_0000;

/// Who owns a directory and whom its access list allows what, by the text
/// form of their security identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Access {
    pub(crate) owner: String,
    /// The entries that allow something on the directory itself, in the
    /// list's order; `None` for a directory without a list, which everyone may
    /// write.
    pub(crate) allowed: Option<Vec<(String, u32)>>,
}

/// What lets another user than `user` write a directory with `access`, if
/// anything. `name` names an identity for the message.
pub(crate) fn problem(
    access: &Access,
    user: &str,
    name: impl Fn(&str) -> String,
) -> Option<String> {
    let trusted = |sid: &str| sid == user || TRUSTED.contains(&sid);
    if !trusted(&access.owner) {
        return Some(format!(
            "it is owned by `{}`, not by the current user `{}`",
            name(&access.owner),
            name(user)
        ));
    }
    let Some(allowed) = &access.allowed else {
        return Some("it has no access list, so every user can write it".to_owned());
    };
    allowed
        .iter()
        .find(|(sid, mask)| {
            mask & WRITES != 0 && !trusted(sid) && !APPS.iter().any(|app| sid.starts_with(app))
        })
        .map(|(sid, _)| {
            format!(
                "its access list lets `{}` write it; `icacls DIRECTORY /inheritance:r /grant:r \
                 *{user}:(OI)(CI)F` leaves it to you",
                name(sid)
            )
        })
}

/// What lets another user write the directory at `path`, if anything.
///
/// # Errors
///
/// The system's error when the owner or the access list cannot be read.
pub fn write_problem(path: &Path) -> io::Result<Option<String>> {
    Ok(problem(&access_of(path)?, &token_sid(TokenUser)?, account))
}

/// Whether the current user owns the directory at `path`, or the group that
/// owns what the process makes, which for an elevated process is the
/// administrators'. A link is not followed and is not a directory.
#[must_use]
pub fn is_own_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        && access_of(path).is_ok_and(|access| {
            [TokenUser, TokenOwner]
                .into_iter()
                .any(|class| token_sid(class).is_ok_and(|sid| sid == access.owner))
        })
}

/// Creates the directory `path`, whose parent exists, with an access list of
/// its own: the current user, the system and the administrators may do
/// everything in it and in what is made in it, and nobody else anything.
///
/// # Errors
///
/// The system's error, as [`std::fs::create_dir`]'s.
pub fn create_private(path: &Path) -> io::Result<()> {
    let list = format!(
        "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
        token_sid(TokenUser)?
    );
    let list = wide(&list);
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `list` is NUL-terminated and outlives the call, `descriptor` is
    // valid for a write, and the size is optional.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            list.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    })?;
    let _free = Local(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let path = verbatim(path)?;
    // SAFETY: `path` is NUL-terminated, and it, the attributes and the
    // descriptor they point to outlive the call.
    check(unsafe { CreateDirectoryW(path.as_ptr(), &raw const attributes) })
}

/// Whether the process `pid` still runs. One that may not be asked, such as
/// another user's, counts as running.
#[must_use]
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: the call takes no memory of ours.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return io::Error::last_os_error().raw_os_error()
            != i32::try_from(ERROR_INVALID_PARAMETER).ok();
    }
    let process = Owned(process);
    let mut code = 0;
    // SAFETY: the handle is open with the right to ask, and `code` is valid
    // for a write.
    let asked = unsafe { GetExitCodeProcess(process.0, &raw mut code) };
    asked == 0 || i32::try_from(code) == Ok(STILL_ACTIVE)
}

/// The owner and the access list of the file or directory at `path`.
fn access_of(path: &Path) -> io::Result<Access> {
    let path = verbatim(path)?;
    let mut owner: PSID = std::ptr::null_mut();
    let mut list: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and outlives the call; the three
    // pointers asked for are valid for writes, and the others are optional.
    let error = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            &raw mut list,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if error != 0 {
        return Err(os_error(error));
    }
    let _free = Local(descriptor);
    // SAFETY: the call succeeded, so `owner` points into the descriptor,
    // which lives to the end of this function.
    let owner = unsafe { text_of(owner) }?;
    if list.is_null() {
        return Ok(Access {
            owner,
            allowed: None,
        });
    }
    // SAFETY: a list that is not null points into the descriptor.
    let count = unsafe { (*list).AceCount };
    let mut allowed = Vec::new();
    for index in 0..u32::from(count) {
        let mut entry: *mut c_void = std::ptr::null_mut();
        // SAFETY: the list is valid, the index is below its count, and
        // `entry` is valid for a write.
        check(unsafe { GetAce(list, index, &raw mut entry) })?;
        // SAFETY: every entry starts with its header.
        let header = unsafe { entry.cast::<ACE_HEADER>().read_unaligned() };
        // `ACCESS_ALLOWED_ACE_TYPE` and `ACCESS_ALLOWED_CALLBACK_ACE_TYPE`,
        // which start alike. An entry that denies something is ignored, which
        // errs on the safe side.
        if !matches!(header.AceType, 0 | 9) || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: an entry of these types is an `ACCESS_ALLOWED_ACE`, whose
        // identifier starts at `SidStart`.
        let (mask, sid) = unsafe {
            (
                (&raw const (*entry).Mask).read_unaligned(),
                text_of((&raw mut (*entry).SidStart).cast())?,
            )
        };
        allowed.push((sid, mask));
    }
    Ok(Access {
        owner,
        allowed: Some(allowed),
    })
}

/// The identifier that the process's token has for `class`: [`TokenUser`],
/// the user, or [`TokenOwner`], the owner of what it makes.
fn token_sid(class: TOKEN_INFORMATION_CLASS) -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process is always valid, and `token`
    // is valid for a write.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) })?;
    let token = Owned(token);
    // `TOKEN_USER` and `TOKEN_OWNER` start with a pointer to the identifier,
    // which follows in the same buffer: 68 bytes at most.
    let mut buffer = [0_u64; 32];
    let mut size = 0;
    // SAFETY: the token is open for queries, and the buffer is valid for a
    // write of the size given.
    check(unsafe {
        GetTokenInformation(
            token.0,
            class,
            buffer.as_mut_ptr().cast(),
            u32::try_from(size_of_val(&buffer)).unwrap_or(0),
            &raw mut size,
        )
    })?;
    // SAFETY: both structures start with a `PSID`, which points into the
    // buffer, and the buffer lives to the end of this function.
    unsafe { text_of(buffer.as_ptr().cast::<PSID>().read()) }
}

/// The text form of `sid`, such as `S-1-5-18`.
///
/// # Safety
///
/// `sid` points to a valid identifier.
unsafe fn text_of(sid: PSID) -> io::Result<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` is valid (the caller's promise), and `text` is valid for
    // a write.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    let _free = Local(text.cast());
    // SAFETY: the call wrote a NUL-terminated string, which lives until it is
    // freed at the end of this function.
    let units = unsafe {
        let mut len = 0_usize;
        while *text.add(len) != 0 {
            len = len.saturating_add(1);
        }
        std::slice::from_raw_parts(text, len)
    };
    Ok(String::from_utf16_lossy(units))
}

/// The account of the identifier `sid`, such as `BUILTIN\Users`, or `sid`
/// itself when the system knows no name.
fn account(sid: &str) -> String {
    lookup(sid).unwrap_or_else(|| sid.to_owned())
}

/// [`account`]'s name, if there is one.
fn lookup(sid: &str) -> Option<String> {
    let text = wide(sid);
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: `text` is NUL-terminated, and `sid` is valid for a write.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut sid) } == 0 {
        return None;
    }
    let _free = Local(sid);
    let (mut name, mut domain) = ([0_u16; 256], [0_u16; 256]);
    let (mut name_len, mut domain_len, mut kind) = (256, 256, 0);
    // SAFETY: `sid` is valid, both buffers are valid for writes of the
    // lengths given, and the system's name is optional.
    let found = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            name.as_mut_ptr(),
            &raw mut name_len,
            domain.as_mut_ptr(),
            &raw mut domain_len,
            &raw mut kind,
        )
    };
    if found == 0 {
        return None;
    }
    let text = |units: &[u16], len: u32| {
        String::from_utf16_lossy(
            units
                .get(..usize::try_from(len).unwrap_or(0))
                .unwrap_or(&[]),
        )
    };
    let (name, domain) = (text(&name, name_len), text(&domain, domain_len));
    Some(if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    })
}

/// `path` as an absolute path without the limit of 260 characters,
/// NUL-terminated.
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    let share: Vec<u16> = "\\\\".encode_utf16().collect();
    let mut out: Vec<u16> = if text.starts_with(&share) {
        // A share's path, or one that is verbatim already.
        text
    } else {
        "\\\\?\\".encode_utf16().chain(text).collect()
    };
    out.push(0);
    Ok(out)
}

/// `text` in UTF-16, NUL-terminated.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The error of a call that returned `ok`, if it is one.
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The error with the system's code `code`.
fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX))
}

/// Memory that a call allocated for its caller, freed when dropped.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that says to free it so, and
        // nothing uses it afterwards.
        unsafe { LocalFree(self.0) };
    }
}

/// A handle that is closed when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle is open and this is its only owner.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";
    const USERS: &str = "S-1-5-32-545";
    /// `FILE_ALL_ACCESS`, `Modify` and `Read and execute`.
    const FULL: u32 = 0x001F_01FF;
    const MODIFY: u32 = 0x0013_01BF;
    const READ: u32 = 0x0012_00A9;

    fn of(owner: &str, allowed: &[(&str, u32)]) -> Option<String> {
        let access = Access {
            owner: owner.to_owned(),
            allowed: Some(
                allowed
                    .iter()
                    .map(|&(sid, mask)| (sid.to_owned(), mask))
                    .collect(),
            ),
        };
        problem(&access, USER, |sid| format!("<{sid}>"))
    }

    /// The rule of the cache's root: its owner and everyone who may write it
    /// are the user, the system or the administrators.
    // @decisions: D-3171
    #[test]
    fn access_rules() {
        let system = "S-1-5-18";
        let administrators = "S-1-5-32-544";
        assert_eq!(of(USER, &[(USER, FULL), (system, FULL)]), None);
        assert_eq!(
            of(administrators, &[(administrators, FULL), (USER, FULL)]),
            None
        );
        assert_eq!(of(USER, &[(USER, FULL), (USERS, READ)]), None);
        for app in ["S-1-15-2-1", "S-1-15-3-1-2-3"] {
            assert_eq!(of(USER, &[(app, FULL), (USER, FULL)]), None);
            assert!(of(app, &[(USER, FULL)]).is_some());
        }
        let modify = of(USER, &[(USER, FULL), (USERS, MODIFY)]).unwrap();
        assert!(
            modify.contains("lets `<S-1-5-32-545>` write it"),
            "{modify}"
        );
        for right in [0x2, 0x4, 0x40, 0x4_0000, 0x1000_0000] {
            assert!(of(USER, &[(OTHER, right)]).is_some(), "{right:#x}");
        }
        let owned = of(OTHER, &[(USER, FULL)]).unwrap();
        assert!(
            owned.starts_with("it is owned by `<S-1-5-21-1-2-3-1002>`"),
            "{owned}"
        );
        let none = Access {
            owner: USER.to_owned(),
            allowed: None,
        };
        assert!(problem(&none, USER, str::to_owned).is_some());
    }

    /// A directory of [`create_private`] passes the check wherever it is, and
    /// what is made in it inherits its list; the check names who else may
    /// write.
    // @decisions: D-3171
    #[test]
    fn access_of_a_private_directory() {
        let dir = std::env::temp_dir().join(format!("cheby-access-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        create_private(&dir).unwrap();
        assert_eq!(
            create_private(&dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let access = access_of(&dir).unwrap();
        assert_eq!(access.allowed.as_ref().map(Vec::len), Some(3), "{access:?}");
        assert_eq!(write_problem(&dir).unwrap(), None);
        assert!(is_own_directory(&dir));
        let inner = dir.join("inner");
        std::fs::create_dir(&inner).unwrap();
        assert_eq!(access_of(&inner).unwrap().allowed.map(|a| a.len()), Some(3));

        let granted = std::process::Command::new("icacls")
            .arg(&inner)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)M"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{granted:?}");
        let why = write_problem(&inner).unwrap().unwrap();
        assert!(why.contains("write it; `icacls "), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!is_own_directory(&dir));
        assert!(write_problem(&dir).is_err());
    }

    /// A process that ended is not alive, and this one is.
    // @decisions: D-3172
    #[test]
    fn access_process_alive() {
        assert!(process_alive(std::process::id()));
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "exit"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        assert!(!process_alive(pid));
    }
}
