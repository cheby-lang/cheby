//! What `cargo xtask lld` and `cargo xtask z3` share: the tools of Visual
//! Studio on Windows (D-3188), and the check of the executable they built.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use object::read::pe::PeFile64;
use object::{Architecture, BinaryFormat, Object as _};

/// How the names of the DLLs of a C runtime start, in lower case.
const RUNTIME_DLLS: &[&str] = &[
    "api-ms-win-crt-",
    "concrt",
    // MinGW's.
    "libgcc_s",
    "libstdc++",
    "libwinpthread",
    "msvcp",
    "msvcr",
    "ucrtbase",
    "vcruntime",
];

/// The tools of Visual Studio that build native code on Windows (D-3188).
pub(crate) struct Msvc {
    /// `INCLUDE`, `LIB` and `PATH` of a Visual Studio prompt; empty inside
    /// one.
    pub(crate) env: Vec<(OsString, OsString)>,
    /// The `cmake` cache entries that name each tool.
    pub(crate) options: Vec<String>,
}

impl Msvc {
    /// The tools for `target`, found as `cc` finds them, without a prompt;
    /// `None` for a target that is not Windows.
    pub(crate) fn find(target: &str) -> Result<Option<Self>, String> {
        if !target.contains("-windows-") {
            return Ok(None);
        }
        let cl = find_msvc_tools::find_tool(target, "cl.exe").ok_or_else(|| {
            format!("Visual Studio's C++ tools for {target} were not found (D-3188)")
        })?;
        let env: Vec<(OsString, OsString)> = cl.env().into_iter().cloned().collect();
        let path = env
            .iter()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let options = msvc_options(target, cl.path(), &dirs)?;
        Ok(Some(Self { env, options }))
    }
}

/// The `cmake` cache entries that name every tool of a build with `cl`, by
/// path, so that no tool of another toolchain on `PATH` is taken: MinGW's
/// `cc` and `windres`, or the `link` of Git's `usr\bin`. The compiler's own
/// tools are beside it, and those of the Windows SDK are in the first of
/// `dirs` that has them.
fn msvc_options(target: &str, cl: &Path, dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let beside: &[(&str, &str)] = &[
        ("CMAKE_C_COMPILER", "cl.exe"),
        ("CMAKE_CXX_COMPILER", "cl.exe"),
        ("CMAKE_LINKER", "link.exe"),
        ("CMAKE_AR", "lib.exe"),
    ];
    // BLAKE3's x86-64 code is in MASM; its arm64 code is in C.
    let masm: &[(&str, &str)] = if target.starts_with("x86_64-") {
        &[("CMAKE_ASM_MASM_COMPILER", "ml64.exe")]
    } else {
        &[]
    };
    let sdk = [("CMAKE_RC_COMPILER", "rc.exe"), ("CMAKE_MT", "mt.exe")];
    let mut options = Vec::new();
    let mut add = |name: &str, tool: &str, path: Option<PathBuf>| {
        let path = path
            .filter(|path| path.is_file())
            .ok_or_else(|| format!("Visual Studio's `{tool}` was not found (D-3188)"))?;
        let path = path
            .to_str()
            .ok_or_else(|| format!("{} is not valid UTF-8", path.display()))?;
        // `cmake` reads a backslash in some of these as an escape.
        options.push(format!("{name}={}", path.replace('\\', "/")));
        Ok::<(), String>(())
    };
    for (name, tool) in beside.iter().chain(masm) {
        add(name, tool, cl.parent().map(|dir| dir.join(tool)))?;
    }
    for (name, tool) in sdk {
        let found = dirs.iter().map(|dir| dir.join(tool)).find(|p| p.is_file());
        add(name, tool, found)?;
    }
    Ok(options)
}

/// Checks that the executable `path` is for `target`, and on Windows that
/// it imports no DLL of a C or C++ runtime (D-3188, D-3194). A compiler of
/// another architecture gives an executable that runs under emulation, so a
/// run alone does not show it.
///
/// # Errors
///
/// An executable that fails one of the checks, or cannot be read.
pub(crate) fn check_executable(path: &Path, target: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    check_target(&bytes, target).map_err(|e| format!("{}: {e}", path.display()))?;
    if target.contains("-windows-") {
        report_imports(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Checks the format and the architecture of `program` against `target`.
fn check_target(program: &[u8], target: &str) -> Result<(), String> {
    let format = if target.contains("-windows-") {
        BinaryFormat::Pe
    } else if target.contains("-apple-") {
        BinaryFormat::MachO
    } else {
        BinaryFormat::Elf
    };
    let architecture = if target.starts_with("aarch64-") {
        Architecture::Aarch64
    } else {
        Architecture::X86_64
    };
    let file = object::File::parse(program).map_err(|e| format!("it is no executable: {e}"))?;
    if (file.format(), file.architecture()) == (format, architecture) {
        Ok(())
    } else {
        Err(format!(
            "it is an executable for {:?} in the format {:?}, not for {target} (D-3194)",
            file.architecture(),
            file.format()
        ))
    }
}

/// Prints the DLLs that `program` imports from with the number of functions
/// and their names, and fails on one of a redistributable C runtime.
pub(crate) fn report_imports(program: &[u8]) -> Result<(), String> {
    let error = |e: object::Error| format!("the program cannot be read: {e}");
    let file = PeFile64::parse(program).map_err(error)?;
    let mut imports: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for import in file.imports().map_err(error)? {
        let import = import.map_err(error)?;
        let name = import.name().name().map_or_else(
            || "a function by its number".to_owned(),
            |name| String::from_utf8_lossy(name).into_owned(),
        );
        imports
            .entry(String::from_utf8_lossy(import.library()).to_ascii_lowercase())
            .or_default()
            .insert(name);
    }
    for (dll, names) in &imports {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        println!("  {dll}: {}: {}", names.len(), names.join(", "));
    }
    match imports.keys().find(|dll| is_runtime_dll(dll)) {
        Some(dll) => Err(format!("the program needs `{dll}`, a DLL of a C runtime")),
        None => Ok(()),
    }
}

/// Whether `dll`, in lower case, belongs to a C runtime.
fn is_runtime_dll(dll: &str) -> bool {
    RUNTIME_DLLS.iter().any(|start| dll.starts_with(start))
}

#[cfg(test)]
mod tests {
    use object::write::Object;
    use object::{Architecture, BinaryFormat, Endianness};

    use super::{check_target, is_runtime_dll, msvc_options};

    /// Every tool of a build on Windows is Visual Studio's, by its path,
    /// although another toolchain's comes first on `PATH`, and a missing one
    /// is an error (D-3188).
    // @decisions: D-3188
    #[test]
    fn native_build_msvc_options() {
        let top = std::env::temp_dir().join(format!("cheby-lld-msvc-{}", std::process::id()));
        let dir = |name: &str, tools: &[&str]| {
            let dir = top.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for tool in tools {
                std::fs::write(dir.join(tool), "").unwrap();
            }
            dir
        };
        let git = dir("git", &["link.exe", "cc.exe", "windres.exe"]);
        let vc = dir("vc", &["cl.exe", "link.exe", "lib.exe", "ml64.exe"]);
        let arm = dir("arm", &["cl.exe", "link.exe", "lib.exe"]);
        let sdk = dir("sdk", &["rc.exe", "mt.exe"]);
        let later = dir("later", &["rc.exe", "mt.exe"]);
        let dirs = [git.clone(), vc.clone(), sdk.clone(), later];
        let entry = |name: &str, dir: &std::path::Path, tool: &str| {
            let path = dir.join(tool).to_str().unwrap().replace('\\', "/");
            format!("{name}={path}")
        };

        let x86_64 = msvc_options("x86_64-pc-windows-msvc", &vc.join("cl.exe"), &dirs).unwrap();
        assert_eq!(
            x86_64,
            [
                entry("CMAKE_C_COMPILER", &vc, "cl.exe"),
                entry("CMAKE_CXX_COMPILER", &vc, "cl.exe"),
                entry("CMAKE_LINKER", &vc, "link.exe"),
                entry("CMAKE_AR", &vc, "lib.exe"),
                entry("CMAKE_ASM_MASM_COMPILER", &vc, "ml64.exe"),
                entry("CMAKE_RC_COMPILER", &sdk, "rc.exe"),
                entry("CMAKE_MT", &sdk, "mt.exe"),
            ]
        );
        let arm64 = msvc_options("aarch64-pc-windows-msvc", &arm.join("cl.exe"), &dirs).unwrap();
        assert!(!arm64.iter().any(|option| option.contains("MASM")));
        assert!(arm64.contains(&entry("CMAKE_LINKER", &arm, "link.exe")));

        let error = msvc_options("aarch64-pc-windows-msvc", &arm.join("cl.exe"), &[git]);
        assert!(error.unwrap_err().contains("`rc.exe`"));
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// An executable of another architecture or system is refused.
    // @decisions: D-3194
    #[test]
    fn native_build_checks_the_target() {
        let made = |format, architecture| {
            Object::new(format, architecture, Endianness::Little)
                .write()
                .unwrap()
        };
        let x86_64 = made(BinaryFormat::Elf, Architecture::X86_64);
        check_target(&x86_64, "x86_64-unknown-linux-gnu").unwrap();
        let error = check_target(&x86_64, "aarch64-unknown-linux-gnu").unwrap_err();
        assert!(error.contains("X86_64"), "{error}");
        let arm = made(BinaryFormat::MachO, Architecture::Aarch64);
        check_target(&arm, "aarch64-apple-darwin").unwrap();
        assert!(check_target(&arm, "aarch64-pc-windows-msvc").is_err());
        assert!(check_target(b"MZ", "x86_64-pc-windows-msvc").is_err());
    }

    // @decisions: D-3136
    #[test]
    fn native_build_knows_the_dlls_of_a_c_runtime() {
        for dll in [
            "vcruntime140.dll",
            "msvcp140.dll",
            "ucrtbase.dll",
            "api-ms-win-crt-heap-l1-1-0.dll",
            "libstdc++-6.dll",
            "libwinpthread-1.dll",
        ] {
            assert!(is_runtime_dll(dll), "{dll}");
        }
        for dll in [
            "kernel32.dll",
            "api-ms-win-core-synch-l1-2-0.dll",
            "ntdll.dll",
        ] {
            assert!(!is_runtime_dll(dll), "{dll}");
        }
    }
}
