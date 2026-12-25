//! What a Linux executable needs from the system beside the objects and
//! the runtime archive, when `cheby build` links it with `lld` and no C
//! toolchain (D-2473, D-2755 to D-2758): the symbols that the stub
//! libraries define, at the versions of glibc 2.28, and the names the
//! start code ([`crate::crt`]) and the linker define.
//!
//! - [`STUB_SYMBOLS`] is the pinned table: every name that the runtime
//!   archive or the start code imports from D-1113's libraries or the
//!   dynamic loader, with the library that defines it and its default
//!   version at glibc 2.28 on x86-64 and on aarch64 (D-2755). It was made
//!   from the archive's imports (`nm -u`) and the glibc 2.28 stubs of zig
//!   0.17.1 (its `abilists`), and the `_Unwind_*` versions from
//!   `libgcc_s.so.1`, which GCC has kept since 3.0. The library is
//!   `libc.so.6` whenever it defines the name at 2.28, else the first of
//!   D-1113's list that does, else the loader; at run time the dynamic
//!   loader binds a name at its version in whichever loaded library
//!   defines it, so the choice only names where the version is needed.
//! - [`UNRESOLVED_WEAK`] are the archive's weak imports that glibc 2.28
//!   lacks: no stub defines them, so they stay null and Rust's `std` falls
//!   back, as it does when the archive is linked with `cc` against glibc
//!   2.28 (D-2757).
//! - [`LINKER_DEFINED`] are the names `lld` defines itself.
//! - [`names`] lists every function of glibc, for what a package's
//!   `@external`s name beyond the table (D-3185).
//!
//! `cargo xtask check-native-libs` checks the table against an archive
//! and against the host's glibc ([`check_archive`], `host`, D-2758).

use std::collections::BTreeMap;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub mod host;
pub mod names;

use object::read::archive::ArchiveFile;
use object::{Object as _, ObjectSymbol as _};

/// An architecture of Linux executables (D-074, D-892).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    /// x86-64.
    X86_64,
    /// aarch64.
    Aarch64,
}

impl Arch {
    /// The host's architecture, on Linux with glibc; `None` elsewhere.
    #[must_use]
    pub const fn host() -> Option<Self> {
        if !cfg!(all(target_os = "linux", target_env = "gnu")) {
            None
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Some(Self::Aarch64)
        } else {
            None
        }
    }

    /// The dynamic loader's path, the executable's `PT_INTERP`.
    #[must_use]
    pub const fn interpreter(self) -> &'static str {
        match self {
            Self::X86_64 => "/lib64/ld-linux-x86-64.so.2",
            Self::Aarch64 => "/lib/ld-linux-aarch64.so.1",
        }
    }

    /// `lld`'s emulation, `-m`.
    #[must_use]
    pub const fn emulation(self) -> &'static str {
        match self {
            Self::X86_64 => "elf_x86_64",
            Self::Aarch64 => "aarch64linux",
        }
    }

    /// The ELF machine.
    #[must_use]
    pub const fn machine(self) -> u16 {
        match self {
            Self::X86_64 => object::elf::EM_X86_64.0,
            Self::Aarch64 => object::elf::EM_AARCH64.0,
        }
    }
}

/// A library a stub stands for: one of D-1113's, in its order, or the
/// dynamic loader, which defines `__tls_get_addr` (D-2755).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Library {
    /// `libgcc_s.so.1`, the unwinder.
    GccS,
    /// `libutil.so.1`.
    Util,
    /// `librt.so.1`.
    Rt,
    /// `libpthread.so.0`.
    Pthread,
    /// `libm.so.6`.
    M,
    /// `libdl.so.2`.
    Dl,
    /// `libc.so.6`.
    C,
    /// The dynamic loader, `ld-linux-x86-64.so.2` or
    /// `ld-linux-aarch64.so.1`.
    Loader,
}

impl Library {
    /// Every library, in the order of the link line: D-1113's, then the
    /// loader.
    pub const ALL: [Self; 8] = [
        Self::GccS,
        Self::Util,
        Self::Rt,
        Self::Pthread,
        Self::M,
        Self::Dl,
        Self::C,
        Self::Loader,
    ];

    /// The library's `DT_SONAME`, the name the executable's `DT_NEEDED`
    /// and version needs give and the file name of its stub.
    #[must_use]
    pub const fn soname(self, arch: Arch) -> &'static str {
        match self {
            Self::GccS => "libgcc_s.so.1",
            Self::Util => "libutil.so.1",
            Self::Rt => "librt.so.1",
            Self::Pthread => "libpthread.so.0",
            Self::M => "libm.so.6",
            Self::Dl => "libdl.so.2",
            Self::C => "libc.so.6",
            Self::Loader => match arch {
                Arch::X86_64 => "ld-linux-x86-64.so.2",
                Arch::Aarch64 => "ld-linux-aarch64.so.1",
            },
        }
    }
}

/// One name of the stubs (D-2755).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StubSymbol {
    /// The name.
    pub name: &'static str,
    /// The library whose stub defines it.
    pub library: Library,
    /// The size of a data object, or `None` for a function.
    pub object_size: Option<u64>,
    /// Its default version at glibc 2.28 on x86-64 and on aarch64, empty
    /// on an architecture whose glibc lacks the name.
    versions: [&'static str; 2],
}

impl StubSymbol {
    /// Its version on `arch`, or `None` when glibc lacks the name there,
    /// as x86-64's lacks `__stack_chk_guard`, which it keeps in the
    /// thread's control block instead.
    #[must_use]
    pub const fn version(&self, arch: Arch) -> Option<&'static str> {
        let version = match arch {
            Arch::X86_64 => self.versions[0],
            Arch::Aarch64 => self.versions[1],
        };
        if version.is_empty() {
            None
        } else {
            Some(version)
        }
    }
}

const fn func(
    name: &'static str,
    library: Library,
    x86_64: &'static str,
    aarch64: &'static str,
) -> StubSymbol {
    StubSymbol {
        name,
        library,
        object_size: None,
        versions: [x86_64, aarch64],
    }
}

const fn object(
    name: &'static str,
    library: Library,
    size: u64,
    x86_64: &'static str,
    aarch64: &'static str,
) -> StubSymbol {
    StubSymbol {
        name,
        library,
        object_size: Some(size),
        versions: [x86_64, aarch64],
    }
}

const GCC_S: Library = Library::GccS;
const PTHREAD: Library = Library::Pthread;
const M: Library = Library::M;
const DL: Library = Library::Dl;
const C: Library = Library::C;
const LOADER: Library = Library::Loader;

/// The names of the stubs, sorted by name (module documentation).
pub const STUB_SYMBOLS: &[StubSymbol] = &[
    func("_Unwind_Backtrace", GCC_S, "GCC_3.3", "GCC_3.3"),
    func("_Unwind_DeleteException", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_FindEnclosingFunction", GCC_S, "GCC_3.3", "GCC_3.3"),
    func("_Unwind_GetCFA", GCC_S, "GCC_3.3", "GCC_3.3"),
    func("_Unwind_GetDataRelBase", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_GetIP", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_GetIPInfo", GCC_S, "GCC_4.2.0", "GCC_4.2.0"),
    func(
        "_Unwind_GetLanguageSpecificData",
        GCC_S,
        "GCC_3.0",
        "GCC_3.0",
    ),
    func("_Unwind_GetRegionStart", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_GetTextRelBase", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_RaiseException", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_Resume", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_SetGR", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("_Unwind_SetIP", GCC_S, "GCC_3.0", "GCC_3.0"),
    func("__cxa_thread_atexit_impl", C, "GLIBC_2.18", "GLIBC_2.18"),
    func("__errno_location", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("__fxstat64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("__fxstatat64", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("__libc_start_main", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("__lxstat64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("__memcpy_chk", C, "GLIBC_2.3.4", "GLIBC_2.17"),
    func("__memset_chk", C, "GLIBC_2.3.4", "GLIBC_2.17"),
    func("__realpath_chk", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("__res_init", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("__stack_chk_fail", C, "GLIBC_2.4", "GLIBC_2.17"),
    // Only aarch64's loader defines it: C code built with a stack
    // protector, such as mimalloc's on Ubuntu, reads the guard from it.
    object("__stack_chk_guard", LOADER, 8, "", "GLIBC_2.17"),
    func("__tls_get_addr", LOADER, "GLIBC_2.3", "GLIBC_2.17"),
    func("__xpg_strerror_r", C, "GLIBC_2.3.4", "GLIBC_2.17"),
    func("__xstat64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("_exit", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("abort", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("accept", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("accept4", C, "GLIBC_2.10", "GLIBC_2.17"),
    func("access", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("bcmp", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("bind", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("calloc", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("chdir", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("chmod", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("chown", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("chroot", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("clock_gettime", C, "GLIBC_2.17", "GLIBC_2.17"),
    func("clock_nanosleep", C, "GLIBC_2.17", "GLIBC_2.17"),
    func("close", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("closedir", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("connect", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("copy_file_range", C, "GLIBC_2.27", "GLIBC_2.27"),
    func("dirfd", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("dl_iterate_phdr", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("dlsym", DL, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("dup", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("dup2", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    object("environ", C, 8, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("epoll_create1", C, "GLIBC_2.9", "GLIBC_2.17"),
    func("epoll_ctl", C, "GLIBC_2.3.2", "GLIBC_2.17"),
    func("epoll_wait", C, "GLIBC_2.3.2", "GLIBC_2.17"),
    func("eventfd", C, "GLIBC_2.7", "GLIBC_2.17"),
    func("execvp", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("exit", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fchmod", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fchmodat", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("fchown", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fcntl", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fdatasync", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fdopendir", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("flock", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fork", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fputs", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("free", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("freeaddrinfo", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("fsync", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("ftruncate64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("futimens", C, "GLIBC_2.6", "GLIBC_2.17"),
    func("gai_strerror", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getaddrinfo", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getauxval", C, "GLIBC_2.16", "GLIBC_2.17"),
    func("getcwd", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getenv", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("gethostname", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getpeername", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getpid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getppid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getpwuid_r", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getrandom", C, "GLIBC_2.25", "GLIBC_2.25"),
    func("getrusage", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getsockname", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getsockopt", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("getuid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("gnu_get_libc_version", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("ioctl", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("kill", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("killpg", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("lchown", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("linkat", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("listen", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("log2", M, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("lseek", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("lseek64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("madvise", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("malloc", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("memcmp", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("memcpy", C, "GLIBC_2.14", "GLIBC_2.17"),
    func("memmove", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("memset", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("mkdir", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("mkdirat", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("mkfifo", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("mmap", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("mmap64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("mprotect", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("munmap", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("open", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("open64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("openat64", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("opendir", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pathconf", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pause", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pipe2", C, "GLIBC_2.9", "GLIBC_2.17"),
    func("poll", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("posix_memalign", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func(
        "posix_spawn_file_actions_adddup2",
        C,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func(
        "posix_spawn_file_actions_destroy",
        C,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func(
        "posix_spawn_file_actions_init",
        C,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func("posix_spawnattr_destroy", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("posix_spawnattr_init", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("posix_spawnattr_setflags", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("posix_spawnattr_setpgroup", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func(
        "posix_spawnattr_setsigdefault",
        C,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func("posix_spawnp", C, "GLIBC_2.15", "GLIBC_2.17"),
    func("prctl", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pread64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("preadv", C, "GLIBC_2.10", "GLIBC_2.17"),
    func("pthread_attr_destroy", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func(
        "pthread_attr_getguardsize",
        PTHREAD,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func(
        "pthread_attr_getstack",
        PTHREAD,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func("pthread_attr_init", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func(
        "pthread_attr_setstacksize",
        PTHREAD,
        "GLIBC_2.2.5",
        "GLIBC_2.17",
    ),
    func("pthread_create", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_detach", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_getattr_np", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_join", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_key_create", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_key_delete", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_mutex_destroy", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_mutex_lock", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_mutex_unlock", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_self", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pthread_setname_np", PTHREAD, "GLIBC_2.12", "GLIBC_2.17"),
    func("pthread_setspecific", PTHREAD, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pwrite64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("pwritev", C, "GLIBC_2.10", "GLIBC_2.17"),
    func("read", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("readdir64", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("readlink", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("readv", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("realloc", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("realpath", C, "GLIBC_2.3", "GLIBC_2.17"),
    func("recv", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("recvfrom", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("recvmsg", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("rename", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("renameat", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("rmdir", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sched_getaffinity", C, "GLIBC_2.3.4", "GLIBC_2.17"),
    func("sched_yield", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("send", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sendfile64", C, "GLIBC_2.3", "GLIBC_2.17"),
    func("sendmsg", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sendto", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setenv", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setgid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setgroups", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setpgid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setsid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setsockopt", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("setuid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("shutdown", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sigaction", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sigaddset", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sigaltstack", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sigemptyset", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("signal", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sleep", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("socket", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("socketpair", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("splice", C, "GLIBC_2.5", "GLIBC_2.17"),
    func("statx", C, "GLIBC_2.28", "GLIBC_2.28"),
    object("stderr", C, 8, "GLIBC_2.2.5", "GLIBC_2.17"),
    object("stdout", C, 8, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("strlen", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("strnlen", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("strtol", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("symlink", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("syscall", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sysconf", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("sysinfo", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("unlink", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("unlinkat", C, "GLIBC_2.4", "GLIBC_2.17"),
    func("unsetenv", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("utimensat", C, "GLIBC_2.6", "GLIBC_2.17"),
    func("waitid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("waitpid", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("write", C, "GLIBC_2.2.5", "GLIBC_2.17"),
    func("writev", C, "GLIBC_2.2.5", "GLIBC_2.17"),
];

/// The archive's weak imports that glibc 2.28 does not have: no stub
/// defines them, so the linker leaves them null (D-2757).
pub const UNRESOLVED_WEAK: &[&str] = &[
    "gettid",
    "pidfd_getpid",
    "pidfd_spawnp",
    "posix_spawn_file_actions_addchdir",
    "posix_spawn_file_actions_addchdir_np",
];

/// The names `lld` defines in every executable.
pub const LINKER_DEFINED: &[&str] = &[
    "_GLOBAL_OFFSET_TABLE_",
    "__init_array_end",
    "__init_array_start",
];

/// The glibc whose versions the stubs carry (D-2473).
pub const GLIBC_FLOOR: (u32, u32) = (2, 28);

/// The oldest glibc that executables run on (D-2767).
pub const OLDEST_SUPPORTED: (u32, u32) = (2, 36);

/// The row of `name` in [`STUB_SYMBOLS`].
#[must_use]
pub fn stub_symbol(name: &str) -> Option<&'static StubSymbol> {
    STUB_SYMBOLS
        .binary_search_by(|row| row.name.cmp(name))
        .ok()
        .and_then(|index| STUB_SYMBOLS.get(index))
}

/// Whether a link for `arch` finds the C name `name`: a row of
/// [`STUB_SYMBOLS`] or a function of [`names`] there.
#[must_use]
pub fn defines(name: &str, arch: Arch) -> bool {
    stub_symbol(name).is_some() || names::function(name, arch).is_some()
}

/// The numbers of a version name such as `GLIBC_2.3.4` or `GCC_4.2.0`,
/// for comparing versions of one prefix.
#[must_use]
pub fn version_numbers(version: &str) -> Option<(&str, Vec<u32>)> {
    let (prefix, numbers) = version.split_once('_')?;
    let numbers: Option<Vec<u32>> = numbers.split('.').map(|n| n.parse().ok()).collect();
    Some((prefix, numbers?))
}

/// Whether `version` is a glibc version no newer than [`GLIBC_FLOOR`],
/// or a version of `libgcc_s`.
#[must_use]
pub fn at_floor(version: &str) -> bool {
    match version_numbers(version) {
        Some(("GLIBC", numbers)) => {
            let (major, minor) = GLIBC_FLOOR;
            numbers.as_slice() <= [major, minor].as_slice()
        }
        Some(("GCC", _)) => true,
        _ => false,
    }
}

/// How an archive imports a name: weakly or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Some member's reference is strong.
    Strong,
    /// Every member's reference is weak.
    Weak,
}

/// The names `archive`'s members import that none of them defines, each
/// with how it is imported: what the stubs, the start code and the
/// linker must define.
///
/// # Errors
///
/// A message when the archive or one of its members cannot be read.
pub fn archive_imports(archive: &[u8]) -> Result<BTreeMap<String, Binding>, String> {
    let file = ArchiveFile::parse(archive).map_err(|e| e.to_string())?;
    let mut imported: BTreeMap<String, Binding> = BTreeMap::new();
    let mut defined = std::collections::BTreeSet::new();
    for member in file.members() {
        let member = member.map_err(|e| e.to_string())?;
        let data = member.data(archive).map_err(|e| e.to_string())?;
        let Ok(object) = object::File::parse(data) else {
            // Not an object, such as rustc's `lib.rmeta`.
            continue;
        };
        for symbol in object.symbols() {
            let Ok(name) = symbol.name() else {
                continue;
            };
            if symbol.is_undefined() {
                if name.is_empty() {
                    continue;
                }
                let binding = if symbol.is_weak() {
                    Binding::Weak
                } else {
                    Binding::Strong
                };
                imported
                    .entry(name.to_owned())
                    .and_modify(|b| {
                        if binding == Binding::Strong {
                            *b = Binding::Strong;
                        }
                    })
                    .or_insert(binding);
            } else if symbol.is_global() {
                defined.insert(name.to_owned());
            }
        }
    }
    imported.retain(|name, _| !defined.contains(name));
    Ok(imported)
}

/// What [`check_archive`] found wrong with one import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportProblem {
    /// A strong import that nothing defines: no row, no start code, no
    /// linker.
    Missing(String),
    /// A weak import that no row defines and [`UNRESOLVED_WEAK`] does
    /// not list.
    UnlistedWeak(String),
}

/// Checks `imports`, an archive's imports ([`archive_imports`]),
/// against the table: each must be a row of [`STUB_SYMBOLS`], a name of
/// the start code ([`crate::crt::DEFINES`]) or of the linker, or, if
/// weak, listed in [`UNRESOLVED_WEAK`] (D-2758).
#[must_use]
pub fn check_archive(imports: &BTreeMap<String, Binding>) -> Vec<ImportProblem> {
    // The map is a BTreeMap: the problems come in name order.
    imports
        .iter()
        .filter_map(|(name, binding)| {
            let name = name.as_str();
            if stub_symbol(name).is_some()
                || crate::crt::DEFINES.contains(&name)
                || LINKER_DEFINED.contains(&name)
            {
                return None;
            }
            match binding {
                Binding::Weak if UNRESOLVED_WEAK.contains(&name) => None,
                Binding::Weak => Some(ImportProblem::UnlistedWeak(name.to_owned())),
                Binding::Strong => Some(ImportProblem::Missing(name.to_owned())),
            }
        })
        .collect()
}
