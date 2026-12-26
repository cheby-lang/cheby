//! A package's shared library (D-941): what `cheby run`, `cheby test`
//! and the REPL load with `dlopen`, and what `cheby build`'s resolver of
//! E0053 opens (D-943).
//!
//! - One library per package with a `[native]` table: the forwarder
//!   object, the package's C objects in `sources` order, then its
//!   `libraries`. `lld` links it, as it links executables (D-2474, D-3182),
//!   with the system's libraries of [`crate::host_libs`] and with
//!   [`flags`], so an undefined name in the package's C code
//!   fails the link at once, as it would in an executable. A package that
//!   names only `libraries` gets the forwarder alone, linked with them, so
//!   the system's loader finds them the same way.
//! - The forwarder ([`FORWARDER_SOURCE`]) defines `cheby_ffi_table`, the
//!   table of the running `cheby`'s `cheby_ffi_` functions, one entry per
//!   function in `cheby.h`'s declaration order and a null word last
//!   (D-1196, D-1226), and each of `cheby.h`'s functions as a
//!   call through its entry, so the package's C code reaches the runtime
//!   of the process that loaded it (D-941). It is compiled beside the
//!   embedded `cheby.h`, which it includes. An executable links no
//!   forwarder: its C objects call the runtime archive's definitions.
//! - `cc`, which compiles the forwarder, and `lld` run in a fresh private directory (`cheby-objects-<pid>-<n>`, as
//!   the link's, D-1112) with relative names, under the output name
//!   `lib<package>.so` or `lib<package>.dylib`, so no path of the machine
//!   reaches the library (macOS takes its install name from it). The
//!   library's bytes come back to the caller, which stores them
//!   (D-1197).
//!
//! On Windows the library is the DLL `<package>.dll`, which exports the names
//! that the objects define and those of the `libraries` that the program binds
//! ([`crate::msvc`], D-3166).
//!
//! [`defined_symbols`] reads the global names a C object defines, for
//! D-944's check that no package defines a name the runtime exports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::process::Command;

use crate::crt;
use crate::host_libs::HostLibs;
use crate::link::{
    CC, LLD_REMOVED_VARS, LldLine, OBJECTS_PREFIX, PrivateDir, REMOVED_VARS, native_object_file,
    sweep_dead,
};
use crate::linker::Flavor;

/// The forwarder's C source (D-941): `cheby_ffi_table`, one entry per
/// function of `cheby.h` in the header's declaration order
/// (`cheby_runtime::ffi::NAMES`, D-1226) and the null word
/// that ends it (D-1196), and a definition of each function that calls
/// through its entry. It includes the embedded `cheby.h`, written beside
/// it, so the compiler checks every definition against the header. The
/// running `cheby` fills the table when it loads the library
/// (`cheby_jit::NativeLibrary::open`).
pub const FORWARDER_SOURCE: &str = "\
/* The forwarder of a package's shared library (D-941): each function of
   cheby.h jumps through this table, which the running cheby fills with its
   runtime's functions in cheby.h's declaration order when it loads the
   library; the null word ends it (D-1196). */
#include \"cheby.h\"

void *cheby_ffi_table[26] = { 0 };

cheby_value *cheby_ffi_dup(cheby_value *v) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[0])(v);
}

void cheby_ffi_drop(cheby_value *v) {
    ((void (*)(cheby_value *))cheby_ffi_table[1])(v);
}

cheby_value *cheby_ffi_string_new(const char *bytes, size_t len) {
    return ((cheby_value * (*)(const char *, size_t))cheby_ffi_table[2])(bytes, len);
}

const char *cheby_ffi_string_bytes(cheby_value *s, size_t *len) {
    return ((const char * (*)(cheby_value *, size_t *))cheby_ffi_table[3])(s, len);
}

cheby_value *cheby_ffi_bytes_new(const uint8_t *data, size_t len) {
    return ((cheby_value * (*)(const uint8_t *, size_t))cheby_ffi_table[4])(data, len);
}

const uint8_t *cheby_ffi_bytes_data(cheby_value *b, size_t *len) {
    return ((const uint8_t * (*)(cheby_value *, size_t *))cheby_ffi_table[5])(b, len);
}

cheby_value *cheby_ffi_int_new(int64_t value) {
    return ((cheby_value * (*)(int64_t))cheby_ffi_table[6])(value);
}

int64_t cheby_ffi_int_get(cheby_value *v) {
    return ((int64_t (*)(cheby_value *))cheby_ffi_table[7])(v);
}

cheby_value *cheby_ffi_float_new(double value) {
    return ((cheby_value * (*)(double))cheby_ffi_table[8])(value);
}

double cheby_ffi_float_get(cheby_value *v) {
    return ((double (*)(cheby_value *))cheby_ffi_table[9])(v);
}

cheby_value *cheby_ffi_bool_new(bool value) {
    return ((cheby_value * (*)(bool))cheby_ffi_table[10])(value);
}

bool cheby_ffi_bool_get(cheby_value *v) {
    return ((bool (*)(cheby_value *))cheby_ffi_table[11])(v);
}

cheby_value *cheby_ffi_nil(void) {
    return ((cheby_value * (*)(void))cheby_ffi_table[12])();
}

cheby_value *cheby_ffi_some(cheby_value *payload) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[13])(payload);
}

cheby_value *cheby_ffi_none(void) {
    return ((cheby_value * (*)(void))cheby_ffi_table[14])();
}

cheby_value *cheby_ffi_option_get(cheby_value *option) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[15])(option);
}

cheby_value *cheby_ffi_ok(cheby_value *payload) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[16])(payload);
}

cheby_value *cheby_ffi_err(cheby_value *payload) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[17])(payload);
}

bool cheby_ffi_result_is_ok(cheby_value *result) {
    return ((bool (*)(cheby_value *))cheby_ffi_table[18])(result);
}

cheby_value *cheby_ffi_result_get(cheby_value *result) {
    return ((cheby_value * (*)(cheby_value *))cheby_ffi_table[19])(result);
}

cheby_value *cheby_ffi_list_new(cheby_value **items, size_t n) {
    return ((cheby_value * (*)(cheby_value **, size_t))cheby_ffi_table[20])(items, n);
}

size_t cheby_ffi_list_length(cheby_value *list) {
    return ((size_t (*)(cheby_value *))cheby_ffi_table[21])(list);
}

cheby_value *cheby_ffi_list_get(cheby_value *list, size_t index) {
    return ((cheby_value * (*)(cheby_value *, size_t))cheby_ffi_table[22])(list, index);
}

int cheby_ffi_write_stdout(const char *bytes, size_t len) {
    return ((int (*)(const char *, size_t))cheby_ffi_table[23])(bytes, len);
}

int cheby_ffi_write_stderr(const char *bytes, size_t len) {
    return ((int (*)(const char *, size_t))cheby_ffi_table[24])(bytes, len);
}
";

/// The number of entries of the forwarder's table: one per function of
/// `cheby.h`, then the null word that ends it (D-1196).
pub const FFI_TABLE_LEN: usize = cheby_runtime::ffi::NAMES.len() + 1;

/// The symbol of the forwarder's table (D-941).
pub const FFI_TABLE: &str = "cheby_ffi_table";

/// The flags of the forwarder's compile: the C compile's fixed ones
/// (D-942), with nothing to include and no path to map, since it is
/// compiled by its relative name in a private directory.
const FORWARDER_FLAGS: [&str; 4] = ["-c", "-O2", "-fPIC", "-g0"];

/// The link flags of a shared library on the host (D-941, D-3182); none on a
/// host without a line. On Linux and macOS every one of the `libraries` stays
/// a dependency of the library even when its own code references none of
/// their names (a package that names only `libraries`), so that the library
/// reaches the names its package's externals bind
/// ([`HostLibs::elf_args`]).
#[must_use]
pub fn flags() -> Vec<String> {
    match LldLine::host() {
        Some(LldLine::Coff) => crate::msvc::DLL_FLAGS
            .iter()
            .chain(&crate::msvc::DLL_LIBRARIES)
            .map(|flag| (*flag).to_owned())
            .collect(),
        Some(LldLine::MachO) => {
            let min = crate::native_libs::MACOS_MIN_VERSION;
            [
                "-arch",
                "arm64",
                "-platform_version",
                "macos",
                min,
                min,
                "-dylib",
                "-dead_strip_dylibs",
                "-adhoc_codesign",
            ]
            .map(str::to_owned)
            .to_vec()
        }
        Some(LldLine::Elf(arch)) => [
            "-m",
            arch.emulation(),
            "-shared",
            "-z",
            "defs",
            "--hash-style=gnu",
            "--eh-frame-hdr",
            "-z",
            "relro",
        ]
        .map(str::to_owned)
        .to_vec(),
        None => Vec::new(),
    }
}

/// The library's file name for the package `package`: `lib<package>.so`,
/// `lib<package>.dylib` on macOS, or `<package>.dll` on Windows.
#[must_use]
pub fn file_name(package: &str) -> String {
    if cfg!(windows) {
        format!("{package}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{package}.dylib")
    } else {
        format!("lib{package}.so")
    }
}

/// What one shared library takes.
#[derive(Clone, Copy, Debug)]
pub struct SharedJob<'a> {
    /// The package's name, which names the library.
    pub package: &'a str,
    /// The package's C objects in `sources` order: `(source, bytes)`.
    pub objects: &'a [(String, Vec<u8>)],
    /// The package's `libraries`, in manifest order.
    pub libraries: &'a [String],
    /// The names of the `libraries` that the library exports, from
    /// [`library_names`].
    pub names: &'a [String],
    /// The `lld` that links (D-2601).
    pub lld: &'a Path,
}

/// Why a shared library could not be made.
#[derive(Debug)]
pub enum ShlibError {
    /// `cc` could not be started: the system's message.
    NoCc(String),
    /// The `lld` at this path could not be started: the system's message.
    NoLld(String),
    /// The forwarder's compile or the link failed: the package, the program
    /// that failed, its status and its output, unparsed.
    Failed {
        package: String,
        tool: &'static str,
        status: String,
        output: String,
    },
    /// A temporary file could not be written or read back.
    Io(String),
}

impl fmt::Display for ShlibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCc(message) | Self::NoLld(message) | Self::Io(message) => {
                write!(f, "{message}")
            }
            // D-1201: plan §7 Q6 (4)'s text.
            Self::Failed {
                package,
                tool,
                status,
                output,
            } => {
                write!(
                    f,
                    "linking the native code of package `{package}` with `{tool}` failed ({status})"
                )?;
                let output = output.trim_end();
                if !output.is_empty() {
                    write!(f, ":\n{output}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ShlibError {}

/// The names of `bound`, which a program's `@external`s bind, that `libraries`
/// define and the shared library must export: none outside Windows, where the
/// loader looks a name up in the libraries behind it too.
///
/// # Errors
///
/// [`ShlibError::Io`] for a library that is not found or cannot be read.
pub fn library_names(
    libraries: &[String],
    bound: &BTreeSet<String>,
) -> Result<Vec<String>, ShlibError> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    crate::msvc::library_files(libraries, &crate::msvc::lib_dirs())
        .and_then(|files| crate::msvc::bound_in(&files, bound))
        .map_err(ShlibError::Io)
}

/// Links `job` into a shared library and returns its bytes (module
/// documentation).
///
/// # Errors
///
/// [`ShlibError::NoCc`] or [`ShlibError::NoLld`] when `cc` or `lld` cannot
/// be started, [`ShlibError::Failed`] with its output when the forwarder's
/// compile or the link fails, [`ShlibError::Io`] when a temporary file cannot
/// be written or read, and on a host without a line.
pub fn link_shared(job: &SharedJob<'_>) -> Result<Vec<u8>, ShlibError> {
    let tmp = std::env::temp_dir();
    sweep_dead(&tmp, OBJECTS_PREFIX);
    let dir =
        PrivateDir::create(&tmp, OBJECTS_PREFIX).map_err(|e| ShlibError::Io(e.to_string()))?;
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes)
            .map_err(|e| ShlibError::Io(format!("cannot write `{}`: {e}", path.display())))
    };
    write(crate::cc::HEADER_NAME, crate::cc::HEADER.as_bytes())?;
    write("forwarder.c", FORWARDER_SOURCE.as_bytes())?;
    let line = LldLine::host()
        .ok_or_else(|| ShlibError::Io(crate::LinkError::NoExecutables.to_string()))?;
    if line == LldLine::Coff {
        return link_dll(job, dir.path());
    }
    let mut compile = Command::new(CC);
    for var in REMOVED_VARS {
        compile.env_remove(var);
    }
    compile.current_dir(dir.path()).args(FORWARDER_FLAGS).args([
        "-o",
        "forwarder.o",
        "forwarder.c",
    ]);
    run_cc(compile, job.package)?;
    let mut inputs = Vec::new();
    if let LldLine::Elf(arch) = line {
        let start = crt::start_object(arch, crt::Start::Shared)
            .map_err(|e| ShlibError::Io(e.to_string()))?;
        write(crt::OBJECT_NAME, &start)?;
        inputs.push(crt::OBJECT_NAME.to_owned());
    }
    inputs.push("forwarder.o".to_owned());
    for (index, (_, bytes)) in job.objects.iter().enumerate() {
        let name = native_object_file(index);
        write(&name, bytes)?;
        inputs.push(name);
    }
    let output = file_name(job.package);
    let host = HostLibs::find()
        .map_err(|e| ShlibError::Io(crate::LinkError::NoHostLibs(e).to_string()))?;
    let (flavor, system) = if line == LldLine::MachO {
        (Flavor::MachO, host.macho_args(job.libraries))
    } else {
        (Flavor::Elf, host.elf_args(job.libraries))
    };
    let mut linker = crate::linker::command(job.lld, flavor);
    for var in LLD_REMOVED_VARS.iter().chain(&crate::macho::REMOVED_VARS) {
        linker.env_remove(var);
    }
    linker
        .current_dir(dir.path())
        .args(flags())
        .args(["-o", &output])
        .args(inputs)
        .args(system);
    run_lld(linker, job)?;
    let path = dir.path().join(&output);
    std::fs::read(&path)
        .map_err(|e| ShlibError::Io(format!("cannot read `{}`: {e}", path.display())))
}

/// [`link_shared`] on Windows, in the directory `dir` that holds the
/// forwarder's source.
fn link_dll(job: &SharedJob<'_>, dir: &Path) -> Result<Vec<u8>, ShlibError> {
    use crate::msvc;
    let io = |what: &str, path: &Path, e: &std::io::Error| {
        ShlibError::Io(format!("cannot {what} `{}`: {e}", path.display()))
    };
    let compiler = crate::cc::compiler_identity()
        .map_err(|e| ShlibError::NoCc(e.to_string()))?
        .path;
    let forwarder = dir.join("forwarder.o");
    let compile = crate::cc::CompileJob {
        root: dir,
        source: "forwarder.c",
        header_dir: dir,
    };
    run_cc(
        msvc::compile_command(&compiler, &compile, &forwarder, &dir.join("forwarder.d")),
        job.package,
    )?;
    let forwarder = std::fs::read(&forwarder).map_err(|e| io("read", &forwarder, &e))?;
    let mut inputs = vec!["forwarder.o".to_owned()];
    let mut exports = definitions(&forwarder).map_err(ShlibError::Io)?;
    for (index, (_, bytes)) in job.objects.iter().enumerate() {
        let name = native_object_file(index);
        let path = dir.join(&name);
        std::fs::write(&path, bytes).map_err(|e| io("write", &path, &e))?;
        inputs.push(name);
        exports.extend(definitions(bytes).map_err(ShlibError::Io)?);
    }
    for name in job.names {
        exports.entry(name.clone()).or_insert(false);
    }
    let list = dir.join("exports.def");
    std::fs::write(&list, msvc::exports_file(&exports)).map_err(|e| io("write", &list, &e))?;
    let libraries =
        msvc::library_files(job.libraries, &msvc::lib_dirs()).map_err(ShlibError::Io)?;
    let output = file_name(job.package);
    run_lld(
        msvc::dll_command(job.lld, dir, &inputs, &libraries, "exports.def", &output),
        job,
    )?;
    let path = dir.join(&output);
    std::fs::read(&path).map_err(|e| io("read", &path, &e))
}

/// Runs `cmd`, the C compiler, for the forwarder of `package`.
fn run_cc(mut cmd: Command, package: &str) -> Result<(), ShlibError> {
    cmd.env("SOURCE_DATE_EPOCH", "0");
    let output = cmd.output().map_err(|e| ShlibError::NoCc(e.to_string()))?;
    check(&output, package, crate::cc::compiler_name())
}

/// Runs `cmd`, the `lld` of `job`.
fn run_lld(mut cmd: Command, job: &SharedJob<'_>) -> Result<(), ShlibError> {
    let output = cmd.output().map_err(|e| {
        let lld = job.lld.to_owned();
        let message = e.to_string();
        ShlibError::NoLld(crate::LinkError::NoLld { lld, message }.to_string())
    })?;
    check(&output, job.package, "lld")
}

/// The error of `tool`, which ran for the library of `package`, when it
/// failed.
fn check(
    output: &std::process::Output,
    package: &str,
    tool: &'static str,
) -> Result<(), ShlibError> {
    if output.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Err(ShlibError::Failed {
        package: package.to_owned(),
        tool,
        status: output.status.to_string(),
        output: text,
    })
}

/// The global names the object `bytes` defines, sorted, as C spells them
/// (Mach-O's leading `_` removed).
///
/// # Errors
///
/// The `object` crate's message when the bytes are not an object.
pub fn defined_symbols(bytes: &[u8]) -> Result<Vec<String>, String> {
    Ok(definitions(bytes)?.into_keys().collect())
}

/// [`defined_symbols`], each with whether it names data. A COFF object also
/// holds copies of the inline functions of its headers, `printf` among them,
/// of which a link takes any one. They are not the object's own, and are left
/// out.
fn definitions(bytes: &[u8]) -> Result<BTreeMap<String, bool>, String> {
    use object::{ComdatKind, Object as _, ObjectComdat as _, ObjectSymbol as _, SymbolKind};
    let file = object::File::parse(bytes).map_err(|e| e.to_string())?;
    let mach_o = matches!(file.format(), object::BinaryFormat::MachO);
    let copies: BTreeSet<usize> = file
        .comdats()
        .filter(|comdat| {
            file.format() == object::BinaryFormat::Coff && comdat.kind() != ComdatKind::NoDuplicates
        })
        .flat_map(|comdat| {
            comdat
                .sections()
                .map(|section| section.0)
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(file
        .symbols()
        .filter(|symbol| symbol.is_global() && !symbol.is_undefined())
        .filter(|symbol| {
            symbol
                .section_index()
                .is_none_or(|section| !copies.contains(&section.0))
        })
        .filter_map(|symbol| {
            let data = symbol.kind() != SymbolKind::Text;
            Some((symbol.name().ok()?.to_owned(), data))
        })
        .map(|(name, data)| {
            let name = if mach_o {
                name.strip_prefix('_')
                    .map_or_else(|| name.clone(), str::to_owned)
            } else {
                name
            };
            (name, data)
        })
        .collect())
}
