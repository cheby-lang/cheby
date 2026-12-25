//! The host's glibc, read from its files (D-2756, D-2758): which
//! versions each library defines and the versions of each name, for
//! `cargo xtask check-native-libs` and for the foreign symbols of a link.
//!
//! The files are found by opening each library by its `DT_SONAME` with
//! `dlopen` and asking the loader for the file (`dlinfo`), so they are
//! the files every program on the host loads.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::sync::OnceLock;

use object::elf;
use object::read::elf::{ElfFile64, Sym as _};
use object::{Endianness, SymbolIndex};

use super::{Arch, Library, OLDEST_SUPPORTED, StubSymbol, at_floor, names, version_numbers};

/// One definition of a name in a library: its version, if any, whether
/// it is the default one, and a data object's size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// The version, or `None` for an unversioned name.
    pub version: Option<String>,
    /// Whether the version is the default (`name@@version`), the one a
    /// link binds.
    pub default: bool,
    /// The size of a data object, or `None` for a function.
    pub object_size: Option<u64>,
}

/// What a library file defines.
#[derive(Clone, Debug, Default)]
pub struct HostLibrary {
    /// The file.
    pub path: PathBuf,
    /// The versions the file defines (`.gnu.version_d`), which the
    /// dynamic loader checks the executable's version needs against.
    pub versions: BTreeSet<String>,
    /// Each defined name with its definitions.
    pub names: BTreeMap<String, Vec<Definition>>,
}

/// Reads the library at `path`.
///
/// # Errors
///
/// A message when the file cannot be read or is not a 64-bit ELF shared
/// library.
pub fn read(path: PathBuf) -> Result<HostLibrary, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = |e: object::read::Error| format!("{}: {e}", path.display());
    let file = ElfFile64::<Endianness>::parse(&*bytes).map_err(bad)?;
    let endian = file.endian();
    let data: &[u8] = &bytes;
    let sections = file.elf_section_table();
    let table = sections.versions(endian, data).map_err(bad)?;
    let symbols = sections
        .symbols(endian, data, elf::SHT_DYNSYM)
        .map_err(bad)?;
    let mut library = HostLibrary::default();
    if let Some(table) = &table {
        for index in 2_u16.. {
            match table.version(elf::VersionIndex(index)) {
                Ok(Some(version)) if version.file().is_none() => {
                    library
                        .versions
                        .insert(String::from_utf8_lossy(version.name()).into_owned());
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    for (index, symbol) in symbols.iter().enumerate() {
        if symbol.st_shndx(endian) == elf::SHN_UNDEF || symbol.st_bind() == elf::STB_LOCAL {
            continue;
        }
        let kind = symbol.st_type();
        if kind != elf::STT_FUNC && kind != elf::STT_OBJECT && kind != elf::STT_GNU_IFUNC {
            continue;
        }
        let Ok(name) = symbols.symbol_name(endian, symbol) else {
            continue;
        };
        let (version, default) = match &table {
            Some(table) => {
                let versym = table.version_index(endian, SymbolIndex(index));
                let version = table
                    .version(versym.index())
                    .ok()
                    .flatten()
                    .map(|v| String::from_utf8_lossy(v.name()).into_owned());
                (version, !versym.is_hidden())
            }
            None => (None, true),
        };
        let object_size = (kind == elf::STT_OBJECT).then(|| symbol.st_size(endian));
        library
            .names
            .entry(String::from_utf8_lossy(name).into_owned())
            .or_default()
            .push(Definition {
                version,
                default,
                object_size,
            });
    }
    library.path = path;
    Ok(library)
}

/// The file the host's dynamic loader opens for `library`.
///
/// # Errors
///
/// The loader's message when it cannot open the library.
pub fn library_path(library: Library, arch: Arch) -> Result<PathBuf, String> {
    let soname = library.soname(arch);
    let name = CString::new(soname).map_err(|e| e.to_string())?;
    // SAFETY: `name` is a valid NUL-terminated string that outlives the
    // call; the libraries are system libraries already loaded into every
    // process, so opening them runs no new initializers.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(format!("{soname}: dlopen failed"));
    }
    let mut map: *const LinkMap = std::ptr::null();
    // SAFETY: `handle` is a live handle from `dlopen`; `RTLD_DI_LINKMAP`
    // writes one pointer to the library's `struct link_map`, which
    // `map` holds.
    let status = unsafe {
        libc::dlinfo(
            handle,
            libc::RTLD_DI_LINKMAP,
            (&raw mut map).cast::<libc::c_void>(),
        )
    };
    let path = if status == 0 && !map.is_null() {
        // SAFETY: the loader's `link_map` stays valid while the library
        // is open, and `l_name` is a NUL-terminated string or null; it is
        // copied before `dlclose`.
        unsafe {
            let name = (*map).l_name;
            (!name.is_null())
                .then(|| PathBuf::from(CStr::from_ptr(name).to_string_lossy().into_owned()))
        }
    } else {
        None
    };
    // SAFETY: `handle` is a live handle from `dlopen`, closed once.
    unsafe {
        libc::dlclose(handle);
    }
    path.filter(|p| p.is_absolute())
        .ok_or_else(|| format!("{soname}: the loader names no file"))
}

/// The start of glibc's public `struct link_map`, whose layout is part
/// of its ABI (`<link.h>`).
#[repr(C)]
struct LinkMap {
    l_addr: usize,
    l_name: *const libc::c_char,
}

/// The host's libraries, read once per process, each keyed by its
/// library; a library that cannot be read is left out.
fn host_libraries() -> &'static BTreeMap<Library, HostLibrary> {
    static LIBRARIES: OnceLock<BTreeMap<Library, HostLibrary>> = OnceLock::new();
    LIBRARIES.get_or_init(|| {
        let Some(arch) = Arch::host() else {
            return BTreeMap::new();
        };
        Library::ALL
            .iter()
            .filter_map(|&library| {
                let path = library_path(library, arch).ok()?;
                read(path).ok().map(|read| (library, read))
            })
            .collect()
    })
}

/// A name of a link's objects that no stub row has, as the host's glibc
/// defines it: the library to put it in, its default version and a data
/// object's size (D-2756).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Foreign {
    /// The library that defines it: `libc.so.6` if that one does, else
    /// the first of [`Library::ALL`].
    pub library: Library,
    /// Its default version on the host, or `None` for an unversioned
    /// name.
    pub version: Option<String>,
    /// The size of a data object, or `None` for a function.
    pub object_size: Option<u64>,
}

/// How the host's glibc defines `name`, a foreign symbol that a
/// package's `@external` names (module documentation), or `None` when
/// no library defines it with a default version.
#[must_use]
pub fn foreign(name: &str) -> Option<Foreign> {
    let libraries = host_libraries();
    let order = std::iter::once(Library::C).chain(Library::ALL);
    for library in order {
        let Some(definitions) = libraries.get(&library).and_then(|lib| lib.names.get(name)) else {
            continue;
        };
        if let Some(definition) = definitions.iter().find(|d| d.default) {
            return Some(Foreign {
                library,
                version: definition.version.clone(),
                object_size: definition.object_size,
            });
        }
    }
    None
}

/// Checks `row` against the host's glibc, which must be 2.28 or newer
/// (D-2758):
///
/// - the row's library on the host defines the row's version, which the
///   dynamic loader checks before it runs anything;
/// - some library on the host defines the name at that version, which the
///   loader binds;
/// - that version is the newest of the name's versions on the host that
///   is no newer than glibc 2.28, so it is the default version a link
///   against glibc 2.28 would have bound (glibc never removes a version).
///
/// # Errors
///
/// What does not hold.
pub fn check_row(row: &StubSymbol, arch: Arch) -> Result<(), String> {
    let Some(version) = row.version(arch) else {
        return Ok(());
    };
    let libraries = host_libraries();
    let soname = row.library.soname(arch);
    let library = libraries
        .get(&row.library)
        .ok_or_else(|| format!("{soname} cannot be read"))?;
    if !library.versions.contains(version) {
        return Err(format!(
            "{} defines no version {version}",
            library.path.display()
        ));
    }
    let mut versions: Vec<&str> = libraries
        .values()
        .filter_map(|lib| lib.names.get(row.name))
        .flatten()
        .filter_map(|d| d.version.as_deref())
        .collect();
    versions.sort_unstable();
    versions.dedup();
    if !versions.contains(&version) {
        return Err(format!(
            "no library defines {}@{version}; the host has {}",
            row.name,
            versions.join(", ")
        ));
    }
    let prefix = version_numbers(version).map(|(prefix, _)| prefix);
    let newest = versions
        .iter()
        .copied()
        .filter(|v| at_floor(v) && version_numbers(v).map(|(p, _)| p) == prefix)
        .max_by_key(|v| version_numbers(v).map(|(_, n)| n));
    if newest != Some(version) {
        return Err(format!(
            "{}@{version} is not the newest version at glibc 2.28 of the host's {}",
            row.name,
            versions.join(", ")
        ));
    }
    Ok(())
}

/// Checks `name`, the function `function` of [`names`], against the host's
/// glibc (D-3185): its version is the newest of the name's versions there
/// that is no newer than [`OLDEST_SUPPORTED`], or the oldest where every one
/// is newer. A function newer than the host's glibc is not checked.
///
/// # Errors
///
/// What does not hold.
pub fn check_function(name: &str, function: names::Function, arch: Arch) -> Result<(), String> {
    let Some(version) = function.version(arch) else {
        return Ok(());
    };
    let numbers = |version: &str| match version_numbers(version) {
        Some(("GLIBC", numbers)) => Some(numbers),
        _ => None,
    };
    let library = host_libraries()
        .get(&function.library)
        .ok_or_else(|| format!("{} cannot be read", function.library.soname(arch)))?;
    let newest = host_libraries()
        .get(&Library::C)
        .and_then(|lib| lib.versions.iter().filter_map(|v| numbers(v)).max());
    if numbers(&version) > newest {
        return Ok(());
    }
    let versions: BTreeSet<Vec<u32>> = library
        .names
        .get(name)
        .into_iter()
        .flatten()
        .filter_map(|d| numbers(d.version.as_deref()?))
        .collect();
    let (major, minor) = OLDEST_SUPPORTED;
    let expected = versions
        .iter()
        .rfind(|v| v.as_slice() <= [major, minor].as_slice())
        .or_else(|| versions.first());
    if expected == numbers(&version).as_ref() {
        Ok(())
    } else {
        Err(format!(
            "{name}@{version}: {} has the versions {versions:?}",
            library.path.display()
        ))
    }
}
