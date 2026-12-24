//! `cargo xtask windows-link --archive FILE`: links the runtime archive
//! `cheby_rt_exe.lib` and a small program against Microsoft's libraries for
//! the archive's platform, with `lld-link`, and says what the executable
//! needs from Windows (D-3136).
//!
//! It is for a person who has fetched the libraries: it reads them from
//! `target/windows-libs/`, where `cargo xtask windows-libs` leaves them, or
//! from the directory that `--libs` names, and never downloads. CI does not
//! run it.
//!
//! - The program's `main` returns 0, and every `cheby_rt_*` function of the
//!   archive is a root of the link, so the parts of the runtime that code
//!   calls are all in it.
//! - An archive built where Microsoft's headers are missing has no mimalloc.
//!   A stand-in then defines its functions and refers to what mimalloc's
//!   source calls (`src/prim/windows/prim.c`). It links and does not work.
//! - The link runs twice, from two directories that each hold every input,
//!   and must write the same bytes (D-264).
//! - The executable may import nothing from a DLL of a redistributable C
//!   runtime (D-2479).
//! - On Windows of the same architecture the program runs, which also has
//!   the loader find every import.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cheby_driver::windows_libs::{self as libs, Arch, List};
use cheby_link::linker::{Flavor, command};
use object::read::archive::ArchiveFile;
use object::read::pe::PeFile64;
use object::write::{Object, Relocation, StandardSection, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, Object as _, ObjectSymbol as _, RelocationFlags,
    SymbolFlags, SymbolKind, SymbolScope, pe,
};

/// The functions of mimalloc that the archive calls.
const MIMALLOC: &[&str] = &[
    "mi_collect",
    "mi_free",
    "mi_malloc",
    "mi_malloc_aligned",
    "mi_realloc",
    "mi_realloc_aligned",
    "mi_zalloc",
    "mi_zalloc_aligned",
];

/// The system functions that mimalloc's source calls on Windows by name; it
/// looks up the others while it runs.
const MIMALLOC_CALLS: &[&str] = &[
    "AdjustTokenPrivileges",
    "CloseHandle",
    "FlsAlloc",
    "FlsFree",
    "FlsGetValue",
    "FlsSetValue",
    "FreeLibrary",
    "GetConsoleScreenBufferInfo",
    "GetCurrentProcess",
    "GetCurrentProcessorNumber",
    "GetEnvironmentVariableA",
    "GetLastError",
    "GetModuleHandleExA",
    "GetProcAddress",
    "GetProcessTimes",
    "GetStdHandle",
    "GetSystemInfo",
    "LoadLibraryA",
    "LookupPrivilegeValueA",
    "OpenProcessToken",
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
    "Sleep",
    "SwitchToThread",
    "SystemFunction036",
    "VirtualAlloc",
    "VirtualFree",
    "VirtualProtect",
    "VirtualQuery",
    "VirtualUnlock",
    "WriteConsoleA",
    "WriteFile",
];

/// How the names of the DLLs of a C runtime start, in lower case.
const RUNTIME_DLLS: &[&str] = &[
    "api-ms-win-crt-",
    "concrt",
    "msvcp",
    "msvcr",
    "ucrtbase",
    "vcruntime",
];

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The runtime archive, `target/<target>/debug/cheby_rt_exe.lib`
    #[arg(long)]
    archive: PathBuf,
    /// The directory that `cargo xtask windows-libs` fetched into
    #[arg(long, default_value = "target/windows-libs")]
    libs: PathBuf,
    /// The `lld` to link with; the Rust toolchain's `rust-lld` without it
    #[arg(long)]
    lld: Option<PathBuf>,
}

/// Runs the command.
pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let read = |path: &Path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    let bytes = read(&args.archive)?;
    let archive = Archive::parse(&bytes)?;
    let platform = archive.arch.platform();
    let list = List::parse(libs::PINNED)?;
    let libs = libs::kept(&list, archive.arch, &root.join(&args.libs)).ok_or_else(|| {
        format!(
            "{} does not hold the pinned libraries for {platform}: `cargo xtask windows-libs` \
             fetches them, once you have accepted Microsoft's terms",
            args.libs.display()
        )
    })?;
    let lld = match &args.lld {
        Some(path) => path.clone(),
        None => rust_lld()?,
    };

    let mut inputs = vec![("main.obj".to_owned(), object(archive.arch, &["main"], &[])?)];
    let missing: Vec<&str> = MIMALLOC
        .iter()
        .copied()
        .filter(|name| archive.undefined.contains(*name))
        .collect();
    if !missing.is_empty() {
        println!("note: the archive has no mimalloc, so a stand-in is linked");
        let stand_in = object(archive.arch, &missing, MIMALLOC_CALLS)?;
        inputs.push(("mimalloc.obj".to_owned(), stand_in));
    }
    let mut roots = String::new();
    for name in &archive.roots {
        roots.push_str("/include:");
        roots.push_str(name);
        roots.push('\n');
    }
    inputs.push(("roots.rsp".to_owned(), roots.into_bytes()));

    let base = root.join("target").join("windows-link").join(platform);
    let _ = std::fs::remove_dir_all(&base);
    let mut linked = Vec::new();
    for place in ["one", "another/place"] {
        let dir = base.join(place);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (name, contents) in &inputs {
            let path = dir.join(name);
            std::fs::write(&path, contents).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        copy(&args.archive, &dir.join("runtime.lib"))?;
        let mut line = command(&lld, Flavor::Coff);
        line.current_dir(&dir)
            .args(["/nologo", "/nodefaultlib", "/Brepro", "/subsystem:console"])
            .args(["/out:program.exe", "/map:program.map", "main.obj"]);
        if !missing.is_empty() {
            line.arg("mimalloc.obj");
        }
        line.args(["@roots.rsp", "runtime.lib"]);
        for (name, path) in libs::LIBRARIES.iter().zip(libs.files()) {
            copy(&path, &dir.join(name))?;
            line.arg(name);
        }
        let out = line
            .output()
            .map_err(|e| format!("cannot run {}: {e}", lld.display()))?;
        if !out.status.success() {
            return Err(format!(
                "the link in {} failed ({}):\n{}{}",
                dir.display(),
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        linked.push(read(&dir.join("program.exe"))?);
        // Only the program and its map stay.
        for name in libs::LIBRARIES.iter().chain(&["runtime.lib"]) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    let [first, second] = linked.as_slice() else {
        return Err("two links gave another number of programs".to_owned());
    };
    if first != second {
        return Err(format!(
            "the two links of {} wrote different bytes",
            base.display()
        ));
    }
    println!(
        "{platform}: {} roots, {} bytes, the same from two directories, SHA-256 {}",
        archive.roots.len(),
        first.len(),
        cheby_driver::proofs::sha256_hex(first)
    );
    report_imports(first)?;
    run_program(
        archive.arch,
        &base.join("one").join("program.exe"),
        missing.is_empty(),
    )
}

/// What the command reads of the archive.
struct Archive {
    arch: Arch,
    /// The `cheby_rt_*` functions it defines.
    roots: BTreeSet<String>,
    /// The names that a member uses and none defines.
    undefined: BTreeSet<String>,
}

impl Archive {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let error = |e: object::Error| format!("the archive cannot be read: {e}");
        let archive = ArchiveFile::parse(bytes).map_err(error)?;
        let mut arch = None;
        let mut defined = BTreeSet::new();
        let mut used = BTreeSet::new();
        for member in archive.members() {
            let data = member.map_err(error)?.data(bytes).map_err(error)?;
            // The import members of `std` are no objects.
            let Ok(file) = object::File::parse(data) else {
                continue;
            };
            if file.format() != BinaryFormat::Coff {
                continue;
            }
            let architecture = file.architecture();
            if architecture == Architecture::X86_64 {
                arch = Some(Arch::X86_64);
            } else if architecture == Architecture::Aarch64 {
                arch = Some(Arch::Aarch64);
            }
            for symbol in file.symbols() {
                let Ok(name) = symbol.name() else { continue };
                if symbol.is_undefined() {
                    used.insert(name.to_owned());
                } else if symbol.is_global() {
                    defined.insert(name.to_owned());
                }
            }
        }
        Ok(Self {
            arch: arch.ok_or("the archive holds no object for x86-64 or arm64 Windows")?,
            undefined: used.difference(&defined).cloned().collect(),
            roots: defined
                .into_iter()
                .filter(|name| name.starts_with("cheby_rt_"))
                .collect(),
        })
    }
}

/// An object that defines each of `functions` as code that returns 0, and
/// refers to the imports `calls`.
fn object(arch: Arch, functions: &[&str], calls: &[&str]) -> Result<Vec<u8>, String> {
    let (architecture, code, address): (_, &[u8], _) = match arch {
        // xor eax, eax; ret
        Arch::X86_64 => (
            Architecture::X86_64,
            b"\x31\xc0\xc3",
            pe::IMAGE_REL_AMD64_ADDR64,
        ),
        // mov w0, 0; ret
        Arch::Aarch64 => (
            Architecture::Aarch64,
            b"\x00\x00\x80\x52\xc0\x03\x5f\xd6",
            pe::IMAGE_REL_ARM64_ADDR64,
        ),
    };
    let mut object = Object::new(BinaryFormat::Coff, architecture, Endianness::Little);
    let text = object.section_id(StandardSection::Text);
    let data = object.section_id(StandardSection::Data);
    let symbol = |name: &str, value, kind, section| Symbol {
        name: name.as_bytes().to_vec(),
        value,
        size: 0,
        kind,
        scope: SymbolScope::Linkage,
        weak: false,
        section,
        flags: SymbolFlags::None,
    };
    for name in functions {
        let at = object.append_section_data(text, code, 16);
        object.add_symbol(symbol(
            name,
            at,
            SymbolKind::Text,
            SymbolSection::Section(text),
        ));
    }
    for name in calls {
        let at = object.append_section_data(data, &[0; 8], 8);
        let name = format!("__imp_{name}");
        let to = object.add_symbol(symbol(&name, 0, SymbolKind::Data, SymbolSection::Undefined));
        object
            .add_relocation(
                data,
                Relocation {
                    offset: at,
                    symbol: to,
                    addend: 0,
                    flags: RelocationFlags::Coff { typ: address },
                },
            )
            .map_err(|e| e.to_string())?;
    }
    object.write().map_err(|e| e.to_string())
}

/// Prints the DLLs that `program` imports from with the number of functions
/// and their names, and fails on one of a redistributable C runtime.
fn report_imports(program: &[u8]) -> Result<(), String> {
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

/// Runs `program` where that is possible.
fn run_program(arch: Arch, program: &Path, whole: bool) -> Result<(), String> {
    let host = match arch {
        Arch::X86_64 => cfg!(all(windows, target_arch = "x86_64")),
        Arch::Aarch64 => cfg!(all(windows, target_arch = "aarch64")),
    };
    if !host || !whole {
        println!("  not run: that needs its own Windows and an archive with mimalloc");
        return Ok(());
    }
    let status = std::process::Command::new(program)
        .status()
        .map_err(|e| format!("cannot run {}: {e}", program.display()))?;
    if status.success() {
        println!("  runs, and exits with 0");
        Ok(())
    } else {
        Err(format!("{} ended with {status}", program.display()))
    }
}

/// Puts the file `from` at `to`, as another name of it where the file system
/// can.
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::hard_link(from, to)
        .or_else(|_| std::fs::copy(from, to).map(drop))
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}

/// The Rust toolchain's `rust-lld`.
fn rust_lld() -> Result<PathBuf, String> {
    let out = std::process::Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    let libdir = String::from_utf8_lossy(&out.stdout);
    let name = format!("rust-lld{}", std::env::consts::EXE_SUFFIX);
    Path::new(libdir.trim())
        .parent()
        .map(|dir| dir.join("bin").join(name))
        .filter(|path| path.is_file())
        .ok_or_else(|| "the Rust toolchain has no rust-lld: name an lld with --lld".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Arch, Archive, MIMALLOC_CALLS, is_runtime_dll, object};

    /// The stand-in defines and refers to what it is asked to, on both
    /// architectures.
    #[test]
    fn windows_link_objects() {
        for arch in [Arch::X86_64, Arch::Aarch64] {
            let bytes = object(arch, &["mi_free", "cheby_rt_x"], MIMALLOC_CALLS).unwrap();
            let mut archive = b"!<arch>\n".to_vec();
            archive
                .extend(format!("{:<16}{:<32}{:<10}`\n", "a.obj/", "0", bytes.len()).into_bytes());
            archive.extend(&bytes);
            let archive = Archive::parse(&archive).unwrap();
            assert_eq!(archive.arch, arch);
            assert!(archive.roots.iter().eq(["cheby_rt_x"]));
            assert_eq!(archive.undefined.len(), MIMALLOC_CALLS.len());
            assert!(archive.undefined.contains("__imp_VirtualAlloc"));
        }
    }

    // @decisions: D-3136
    #[test]
    fn windows_link_knows_the_dlls_of_a_c_runtime() {
        for dll in [
            "vcruntime140.dll",
            "msvcp140.dll",
            "ucrtbase.dll",
            "api-ms-win-crt-heap-l1-1-0.dll",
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
