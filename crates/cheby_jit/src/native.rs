//! A package's native code in the JIT (D-941): its shared library, opened
//! with `dlopen(path, RTLD_NOW | RTLD_LOCAL)` and never closed, and the
//! resolver of D-455 over the runtime, the package libraries and the
//! process.
//!
//! The order is D-941's: the runtime's symbols (`cheby_runtime::symbols()`)
//! first, then the package libraries in the order they were added (build
//! order), then the process: `dlsym(RTLD_DEFAULT)`, and on Windows a fixed
//! list of the system's libraries (D-3142). `RTLD_LOCAL` keeps a
//! library's names out of the process's table, so the third step never
//! finds them by accident and two packages' libraries do not meet.
//!
//! A library is never unloaded: code compiled against it may run until
//! the process exits (a REPL session's detached fibers, D-712), and the
//! forwarder's table it holds is the running `cheby`'s: [`NativeLibrary::open`]
//! fills it with the runtime's `cheby_ffi_` functions (D-941, D-945).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rustc_hash::FxHashMap;

/// A package's shared library, opened with `dlopen(RTLD_NOW |
/// RTLD_LOCAL)` and never closed (D-941).
#[derive(Debug)]
pub struct NativeLibrary {
    /// The `dlopen` handle, as an integer so the library is `Send` and
    /// `Sync` (a handle may be used from any thread).
    handle: usize,
    /// The file it was opened from.
    path: PathBuf,
}

impl NativeLibrary {
    /// Opens the shared library at `path`, resolving every name it needs
    /// now (`RTLD_NOW`), so a missing one fails here rather than at a
    /// call.
    ///
    /// # Errors
    ///
    /// The loader's message when the library cannot be opened.
    pub fn open(path: &Path) -> Result<Self, String> {
        let handle = loader::open(path)?;
        let library = Self {
            handle,
            path: path.to_path_buf(),
        };
        library.fill_table();
        Ok(library)
    }

    /// Fills the forwarder's `cheby_ffi_table` with this process's
    /// `cheby_ffi_` functions, in `cheby.h`'s declaration order
    /// (`cheby_runtime::ffi::table`, D-941, D-1226), so the
    /// package's C code reaches the runtime that loaded it. A library
    /// without the table (not a package's) is left alone.
    #[expect(
        clippy::cast_ptr_alignment,
        reason = "the symbol is the C array `void *cheby_ffi_table[]`, which the C compiler aligns \
                  as a pointer"
    )]
    fn fill_table(&self) {
        let Some(table) = self.lookup(cheby_runtime::ffi::TABLE_SYMBOL) else {
            return;
        };
        let table = table.cast_mut().cast::<*const u8>();
        for (index, address) in cheby_runtime::ffi::table().into_iter().enumerate() {
            // SAFETY: the forwarder defines `cheby_ffi_table` as a writable
            // array of one pointer per function of `cheby.h` and a null word
            // (`cheby_link::shlib::FORWARDER_SOURCE`), and a library's key
            // covers the forwarder's source (D-1197), so this library's
            // table has `table()`'s length plus one. Nothing runs the
            // library's C code before `open` returns.
            unsafe { table.add(index).write(address) };
        }
    }

    /// The file the library was opened from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The address of `symbol` in the library or the libraries it links
    /// (`dlsym` on its handle), if it defines it.
    #[must_use]
    pub fn lookup(&self, symbol: &str) -> Option<*const u8> {
        loader::lookup(self.handle, symbol)
    }
}

/// What separates a native symbol from its library generation in the name
/// a batch imports it under ([`generation_symbol`]): no C identifier holds
/// `$`.
const GENERATION_MARK: &str = "$cheby$gen";

/// The name under which code compiled after a REPL `:reload` that changed
/// the package's native code imports `symbol` (D-712, D-941): Cranelift
/// resolves a name once per JIT, and the session's import words serve
/// every batch (D-1105), so the new code needs names of its own to reach
/// the new library while old code keeps the old one. A JIT resolves it in
/// the libraries of `generation` ([`crate::Jit::add_library_generation`])
/// (D-1197). Generation 0 is the plain symbol.
#[must_use]
pub fn generation_symbol(symbol: &str, generation: u32) -> String {
    if generation == 0 {
        symbol.to_owned()
    } else {
        format!("{symbol}{GENERATION_MARK}{generation}")
    }
}

/// The symbol a name of [`generation_symbol`] stands for, and its
/// generation; a plain symbol is generation 0.
#[must_use]
pub fn split_generation(name: &str) -> (&str, u32) {
    name.rsplit_once(GENERATION_MARK)
        .and_then(|(symbol, digits)| {
            let generation = digits.parse::<u32>().ok()?;
            (generation > 0 && !digits.starts_with('0')).then_some((symbol, generation))
        })
        .unwrap_or((name, 0))
}

/// The address of the runtime's symbol `name` (`cheby_runtime::symbols()`).
/// The table by name is made once per process: loading a program asks for a
/// name per record and symbol (D-3104).
pub(crate) fn runtime_symbol(name: &str) -> Option<*const u8> {
    static BY_NAME: OnceLock<FxHashMap<&'static str, usize>> = OnceLock::new();
    BY_NAME
        .get_or_init(|| {
            cheby_runtime::symbols()
                .into_iter()
                .map(|(name, address)| (name, address.expose_provenance()))
                .collect()
        })
        .get(name)
        .map(|&address| std::ptr::with_exposed_provenance(address))
}

/// D-941's resolver: the address `symbol` resolves to in the runtime's
/// symbols, then in `libraries` in order, then in the process, then among
/// the C functions the runtime supplies (D-3158); `None` when nothing
/// defines it. The JIT binds a native symbol to the same
/// address, and the driver decides E0053 with it before anything runs
/// (D-943).
#[must_use]
pub fn resolve(symbol: &str, libraries: &[std::sync::Arc<NativeLibrary>]) -> Option<*const u8> {
    if let Some(address) = runtime_symbol(symbol) {
        return Some(address);
    }
    libraries
        .iter()
        .find_map(|library| library.lookup(symbol))
        .or_else(|| process_symbol(symbol))
}

/// The address of `symbol` in the process, or that of the runtime's own
/// function for a C library that lacks it (D-3158).
pub(crate) fn process_symbol(symbol: &str) -> Option<*const u8> {
    loader::lookup_process(symbol).or_else(|| cheby_runtime::c_library::supplied(symbol))
}

#[cfg(unix)]
mod loader {
    use std::ffi::{CStr, CString};
    use std::path::Path;

    pub(super) fn open(path: &Path) -> Result<usize, String> {
        use std::os::unix::ffi::OsStrExt as _;
        let name = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the
        // call. The library is the package's own native code, which the
        // program asked for (D-941); running its initializers is what
        // loading it means, as for a linked executable.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            // SAFETY: `dlerror` returns null or a NUL-terminated string that
            // stays valid until the next `dl*` call on this thread, and it
            // is copied before any.
            let message = unsafe {
                let error = libc::dlerror();
                if error.is_null() {
                    String::from("dlopen failed")
                } else {
                    CStr::from_ptr(error).to_string_lossy().into_owned()
                }
            };
            return Err(message);
        }
        Ok(handle.expose_provenance())
    }

    pub(super) fn lookup(handle: usize, symbol: &str) -> Option<*const u8> {
        let name = CString::new(symbol).ok()?;
        let handle = std::ptr::with_exposed_provenance_mut::<libc::c_void>(handle);
        // SAFETY: `handle` came from a successful `dlopen` and is never
        // closed, so it stays valid; `name` is a valid NUL-terminated
        // string; `dlsym` only looks the name up.
        let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
        (!address.is_null()).then_some(address.cast_const().cast::<u8>())
    }

    pub(super) fn lookup_process(symbol: &str) -> Option<*const u8> {
        let name = CString::new(symbol).ok()?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the
        // call, and `RTLD_DEFAULT` is a valid handle; `dlsym` only reads.
        let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!address.is_null()).then_some(address.cast_const().cast::<u8>())
    }
}

#[cfg(windows)]
mod loader {
    use std::ffi::{CStr, CString};
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH,
        LoadLibraryExA, LoadLibraryExW,
    };

    /// The system's libraries that stand for the process (D-3142): those
    /// behind the libraries of Microsoft that an executable links (D-3130,
    /// D-3162).
    /// The C runtime is first, since `ntdll.dll` exports some of its names.
    const SYSTEM: [&CStr; 6] = [
        c"ucrtbase.dll",
        c"kernel32.dll",
        c"ntdll.dll",
        c"advapi32.dll",
        c"userenv.dll",
        c"bcrypt.dll",
    ];

    /// Loads the library at `path`, an absolute path. The DLLs behind it are
    /// found as an executable's are: in the system's directory and in `PATH`.
    pub(super) fn open(path: &Path) -> Result<usize, String> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `name` is NUL-terminated and outlives the call, and the
        // reserved file handle is null. The library is the package's own
        // native code, which the program asked for (D-941); running its
        // initializers is what loading it means, as for a linked executable.
        let module = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )
        };
        if module.is_null() {
            return Err(format!(
                "{}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(module.expose_provenance())
    }

    pub(super) fn lookup(handle: usize, symbol: &str) -> Option<*const u8> {
        let name = CString::new(symbol).ok()?;
        let module: HMODULE = std::ptr::with_exposed_provenance_mut(handle);
        // SAFETY: `module` came from a successful `LoadLibraryExA` and is
        // never freed, so it stays valid; `name` is a valid NUL-terminated
        // string; `GetProcAddress` only looks the name up.
        let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) };
        #[expect(clippy::as_conversions, reason = "a function's address")]
        address.map(|function| function as *const u8)
    }

    /// Windows has no `RTLD_DEFAULT`: the name is looked up in [`SYSTEM`],
    /// in order.
    pub(super) fn lookup_process(symbol: &str) -> Option<*const u8> {
        static MODULES: OnceLock<Vec<usize>> = OnceLock::new();
        MODULES
            .get_or_init(|| SYSTEM.iter().filter_map(|name| load(name)).collect())
            .iter()
            .find_map(|&module| lookup(module, symbol))
    }

    /// The handle of the system's library `name`.
    fn load(name: &CStr) -> Option<usize> {
        // SAFETY: `name` is NUL-terminated and the reserved file handle is
        // null. Only the system's directory is searched, and its libraries
        // may be loaded by any program at any time.
        let module = unsafe {
            LoadLibraryExA(
                name.as_ptr().cast(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        (!module.is_null()).then(|| module.expose_provenance())
    }

    #[cfg(test)]
    mod tests {
        use super::{SYSTEM, load, lookup, lookup_process};

        /// D-3142: every library of the list exists, C functions and system
        /// functions are found, and a name in two libraries is the C
        /// runtime's.
        // @decisions: D-3142
        #[test]
        fn the_process_is_a_list_of_system_libraries() {
            assert!(SYSTEM.iter().all(|name| load(name).is_some()));
            for name in [
                "labs",
                "strlen",
                "GetTickCount64",
                "RtlGetVersion",
                "BCryptGenRandom",
            ] {
                assert!(lookup_process(name).is_some(), "{name}");
            }
            let runtime = load(SYSTEM[0]).unwrap();
            assert_eq!(lookup_process("labs"), lookup(runtime, "labs"));
        }

        /// A library that is loaded but not in the list answers for
        /// nothing, and neither does a name that no C function can have.
        #[test]
        fn no_other_library_answers() {
            let sockets = load(c"ws2_32.dll").unwrap();
            assert!(lookup(sockets, "WSAStartup").is_some());
            for name in ["WSAStartup", "no_such_symbol_anywhere", "a\0b"] {
                assert_eq!(lookup_process(name), None, "{name}");
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod loader {
    use std::path::Path;

    pub(super) fn open(path: &Path) -> Result<usize, String> {
        Err(format!(
            "{}: this platform loads no native code",
            path.display()
        ))
    }

    pub(super) fn lookup(_handle: usize, _symbol: &str) -> Option<*const u8> {
        None
    }

    /// Only the runtime's symbols are known here.
    pub(super) fn lookup_process(_symbol: &str) -> Option<*const u8> {
        None
    }
}
