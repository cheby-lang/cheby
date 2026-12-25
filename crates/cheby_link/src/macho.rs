//! What a macOS executable needs beside the objects and the runtime
//! archive when `cheby build` links it with `lld` alone, with no Xcode
//! tools (D-2471, D-2473, D-2792 to D-2797): the line of `ld64.lld` and
//! the text stubs of the system libraries it links against.
//!
//! - The line is [`lld_flags`]: `-arch arm64`, `-platform_version macos`
//!   with D-2766's 13.3 as both the minimum and the SDK version,
//!   `-dead_strip` and `-S` as D-1112's line through `cc` has them,
//!   `-dead_strip_dylibs`, chained fixups and the ad-hoc signature, then
//!   the map file that the `.dSYM` is written from (D-2922), the objects,
//!   the archive and the stubs (D-2792).
//! - The stubs are `.tbd` files, the text stubs of Apple's SDKs (TAPI
//!   version 4), which [`tbd`] writes for each link from the names the
//!   link imports ([`imports`]): every name that an object or a member
//!   of the runtime archive imports and none of them defines, but the
//!   names `lld` defines itself ([`is_linker_defined`]) and Cheby's own
//!   ([`is_chebys`]), which no library of the system has, so that `lld`
//!   refuses a link that lacks one (D-3198). Each goes into
//!   the stub of `libSystem.B.dylib`, but the names of libiconv's
//!   interface ([`ICONV_NAMES`]), which go into the stub of
//!   `libiconv.2.dylib` (D-2793, D-2794). macOS has no symbol versions,
//!   and `libSystem` re-exports the C library, the math library, the
//!   threads, the loader's interface and the unwinder, so the names alone
//!   are the whole stub.
//! - `lld` writes the ad-hoc signature that arm64 macOS requires, and an
//!   `LC_UUID` that it derives from the image and the output's basename,
//!   so both are deterministic (D-2795).
//!
//! Nothing here depends on the host, so a link for macOS reads the same
//! on every host (D-2491). `cargo xtask check-native-libs` checks on
//! macOS that the host's libraries define every name of the stubs that a
//! runtime archive gives (D-2797).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use cheby_codegen_clif::mangle;
use object::read::archive::ArchiveFile;
use object::{Object as _, ObjectSymbol as _};

use crate::dsym::MAP_FILE;
use crate::link::{LLD_REMOVED_VARS, LinkJob, LldLine, sanitizer, sanitizer_args};
use crate::linker::Flavor;
use crate::{LinkError, native_libs};

/// The target of the stubs and the executables: macOS on arm64, the only
/// macOS Cheby supports (D-892).
pub const TARGET: &str = "arm64-macos";

/// The variables removed from `ld64.lld`'s environment: those of the
/// ELF line, and `ZERO_AR_DATE`, which changes the debug map's times
/// (D-2792).
pub const REMOVED_VARS: [&str; 4] = [
    LLD_REMOVED_VARS[0],
    LLD_REMOVED_VARS[1],
    LLD_REMOVED_VARS[2],
    "ZERO_AR_DATE",
];

/// One system library a stub stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dylib {
    /// The path the executable's `LC_LOAD_DYLIB` names, which the
    /// loader opens: the file of D-1113's list.
    pub install_name: &'static str,
    /// The stub's file name in the objects' directory.
    pub stub: &'static str,
}

/// `libSystem.B.dylib`, which every executable links: `-lSystem`,
/// `-lc` and `-lm` of D-1113's list name it (D-2793).
pub const LIBSYSTEM: Dylib = Dylib {
    install_name: "/usr/lib/libSystem.B.dylib",
    stub: "libSystem.tbd",
};

/// `libiconv.2.dylib`, `-liconv` of D-1113's list (D-2794).
pub const LIBICONV: Dylib = Dylib {
    install_name: "/usr/lib/libiconv.2.dylib",
    stub: "libiconv.tbd",
};

/// The names of libiconv's interface, with Mach-O's `_`, sorted: a link
/// that imports one gets the stub of [`LIBICONV`] with it (D-2794).
/// `libSystem` does not define them.
pub const ICONV_NAMES: [&str; 5] = [
    "_iconv",
    "_iconv_close",
    "_iconv_open",
    "_iconvctl",
    "_iconvlist",
];

/// The current and compatibility version the stubs give each library,
/// which the executable's `LC_LOAD_DYLIB` records: the loader accepts a
/// library whose compatibility version is at least this, which every
/// version is (D-2793).
pub const STUB_VERSION: &str = "1.0.0";

/// The names `lld` defines itself in an executable, which an object may
/// import: the Mach-O header and the DSO handle.
pub const LINKER_DEFINED: [&str; 2] = ["__mh_execute_header", "___dso_handle"];

/// The prefixes of the names of a section's or a segment's bounds,
/// `section$start$<segment>$<section>` and its kin, which `lld` defines
/// (`crate::gc`).
const BOUNDS_PREFIXES: [&str; 4] = [
    "section$start$",
    "section$end$",
    "segment$start$",
    "segment$end$",
];

/// Whether `lld` defines `name` itself ([`LINKER_DEFINED`] and the bounds
/// of sections and segments), so no stub lists it.
#[must_use]
pub fn is_linker_defined(name: &str) -> bool {
    LINKER_DEFINED.contains(&name) || BOUNDS_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Whether `name` is one that only Cheby's own code defines: a function of
/// the runtime or its ID (D-930), or a generated symbol. The stubs must not
/// have it: they would then define a function that the runtime archive
/// lacks, and the executable would fail only when it starts (D-3198).
#[must_use]
pub fn is_chebys(name: &str) -> bool {
    name.strip_prefix('_')
        .is_some_and(|name| name.starts_with("cheby_rt_") || name.starts_with(mangle::PREFIX))
}

/// The flags of D-2792's line, before the output and the inputs.
#[must_use]
pub fn lld_flags() -> Vec<String> {
    let min = native_libs::MACOS_MIN_VERSION;
    [
        "-arch",
        "arm64",
        "-platform_version",
        "macos",
        min,
        min,
        "-dead_strip",
        "-dead_strip_dylibs",
        "-S",
        "-fixup_chains",
        "-adhoc_codesign",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The command that links `names` (the objects' files in `objects`, in
/// order) with `job`'s archive into `staged` (D-2792): the objects, the
/// archive, then `system`, the stubs' files, each a relative path in
/// `objects`, or what [`crate::host_libs::HostLibs::macho_args`] gives.
#[must_use]
pub fn lld_command(
    job: &LinkJob<'_>,
    objects: &Path,
    staged: &Path,
    names: &[String],
    system: &[OsString],
) -> Command {
    let mut cmd = crate::linker::command(job.lld, Flavor::MachO);
    for var in REMOVED_VARS {
        cmd.env_remove(var);
    }
    cmd.current_dir(objects)
        .args(lld_flags())
        .args(sanitizer_args(LldLine::MachO, sanitizer(LldLine::MachO)))
        .args(["-map", MAP_FILE])
        .arg("-o")
        .arg(output_argument(staged))
        .args(names)
        .arg(job.archive)
        .args(system);
    cmd
}

/// `staged` as the value of `-o` (D-3247). `lld` signs the executable under
/// what follows the last `/` of the value, so a path of Windows gets that
/// separator: with its own one the whole path would be the name, which holds
/// a directory of this machine and is another one in each build.
fn output_argument(staged: &Path) -> OsString {
    match staged.to_str() {
        Some(path) if cfg!(windows) => with_slashes(path).into(),
        _ => staged.into(),
    }
}

/// The path `path` of Windows with `/` between its names. The prefix of a
/// path that Windows takes as it is goes, since only `\` separates names
/// there; `lld` adds it again to a path that is too long without.
pub(crate) fn with_slashes(path: &str) -> String {
    let plain = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    };
    plain.replace('\\', "/")
}

/// The names a link imports from the system (D-2793): those that
/// `objects` or a member of `archive` (the runtime archive's bytes, read
/// from `archive_path`) import and that none of them defines, but those
/// `lld` defines ([`is_linker_defined`]) and Cheby's own ([`is_chebys`]). A member that is not an object,
/// such as rustc's `lib.rmeta`, and a name that is not UTF-8 count for
/// nothing.
///
/// # Errors
///
/// [`LinkError::Object`] when an object cannot be read, and
/// [`LinkError::BadArchive`] when the archive cannot.
pub fn imports(
    objects: &[(String, Vec<u8>)],
    archive_path: &Path,
    archive: &[u8],
) -> Result<BTreeSet<String>, LinkError> {
    let mut names = Names::default();
    for (module, bytes) in objects {
        let file = object::File::parse(bytes.as_slice())
            .map_err(|e| LinkError::Object(format!("`{module}`: {e}")))?;
        names.add(&file);
    }
    let bad = |e: object::Error| LinkError::BadArchive {
        path: archive_path.to_owned(),
        message: e.to_string(),
    };
    let file = ArchiveFile::parse(archive).map_err(bad)?;
    for member in file.members() {
        let data = member.map_err(bad)?.data(archive).map_err(bad)?;
        if let Ok(object) = object::File::parse(data) {
            names.add(&object);
        }
    }
    let Names { imported, defined } = names;
    Ok(imported
        .into_iter()
        .filter(|name| !defined.contains(name) && !is_linker_defined(name) && !is_chebys(name))
        .collect())
}

/// The names that objects import and define.
#[derive(Default)]
struct Names {
    imported: BTreeSet<String>,
    defined: BTreeSet<String>,
}

impl Names {
    fn add(&mut self, file: &object::File<'_>) {
        for symbol in file.symbols() {
            let Ok(name) = symbol.name() else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            if symbol.is_undefined() {
                self.imported.insert(name.to_owned());
            } else if symbol.is_global() {
                self.defined.insert(name.to_owned());
            }
        }
    }
}

/// The stubs of a link that imports `imports` (D-2793, D-2794): the file
/// name and the text of each, [`LIBSYSTEM`]'s always, since the loader
/// needs `libSystem` in every executable, and [`LIBICONV`]'s when a name
/// of [`ICONV_NAMES`] is imported.
#[must_use]
pub fn stubs(imports: &BTreeSet<String>) -> Vec<(&'static str, String)> {
    let (iconv, system): (Vec<&str>, Vec<&str>) = imports
        .iter()
        .map(String::as_str)
        .partition(|name| ICONV_NAMES.contains(name));
    let mut stubs = vec![(LIBSYSTEM.stub, tbd(&LIBSYSTEM, &system))];
    if !iconv.is_empty() {
        stubs.push((LIBICONV.stub, tbd(&LIBICONV, &iconv)));
    }
    stubs
}

/// The text of `dylib`'s stub, a TAPI file of version 4 for [`TARGET`]
/// that exports `symbols`, in their order, each a quoted YAML string, and
/// nothing else (D-2793). The text depends only on its arguments.
#[must_use]
pub fn tbd(dylib: &Dylib, symbols: &[&str]) -> String {
    let mut text = String::from("--- !tapi-tbd\ntbd-version: 4\n");
    for (key, value) in [
        ("targets", format!("[ {TARGET} ]")),
        ("install-name", quoted(dylib.install_name)),
        ("current-version", STUB_VERSION.to_owned()),
        ("compatibility-version", STUB_VERSION.to_owned()),
    ] {
        text.push_str(key);
        text.push_str(": ");
        text.push_str(&value);
        text.push('\n');
    }
    if !symbols.is_empty() {
        text.push_str("exports:\n  - targets: [ ");
        text.push_str(TARGET);
        text.push_str(" ]\n    symbols:\n");
        for symbol in symbols {
            text.push_str("      - ");
            text.push_str(&quoted(symbol));
            text.push('\n');
        }
    }
    text.push_str("...\n");
    text
}

/// `s` as a single-quoted YAML scalar, in which only `'` is written
/// twice.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}
