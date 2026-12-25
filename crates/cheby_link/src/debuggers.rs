//! The formatters that show a program's values in debuggers (D-2481), and how
//! a debugger finds them (D-3220).
//!
//! - [`PYTHON`] serves GDB and LLDB, and [`NATVIS`] Visual Studio, `WinDbg`
//!   and `cdb`. Both read the program's memory and run none of its code. They
//!   know a uniform word by [`VALUE`], the type below its Cheby type in the
//!   debug info (D-3217), and a constructor's names by the runtime's table
//!   [`TABLE`] (D-3218).
//! - A link for Linux with full debug info has an object more,
//!   [`gdb_object`], whose `.debug_gdb_scripts` GDB reads when it loads the
//!   executable.
//! - One for macOS has the script in the `.dSYM`, under the name that LLDB
//!   looks for ([`lldb_module`]).
//! - One for Windows gives `lld-link` the natvis file, which it writes into
//!   the PDB, and an object more, [`windows_object`], that tells the type of
//!   the runtime's table.
//!
//! An executable without full debug info has no variables to show, so it gets
//! none of this.

use std::ffi::OsStr;

use object::write::{Object, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};

use crate::glibc::Arch;
use crate::{LinkError, codeview};

/// The formatters for GDB and LLDB.
pub const PYTHON: &str = include_str!("debuggers/cheby_debug.py");

/// The formatters for Visual Studio, `WinDbg` and `cdb`.
pub const NATVIS: &str = include_str!("debuggers/cheby.natvis");

/// The type of every uniform word (D-273) in debug info, between the Cheby
/// type and the number that holds it.
pub(crate) const VALUE: &str = "cheby_value";

/// The runtime's table of a program's layouts (`cheby_runtime`'s
/// `debug_table.rs`).
const TABLE: &str = "cheby_rt_debug_layouts";

/// The file name of the object that a link has more. No module's object has
/// it, since theirs start with `m.`.
pub(crate) const OBJECT_NAME: &str = "cb$debug.o";

/// The file name of [`NATVIS`], which the PDB keeps.
pub(crate) const NATVIS_FILE: &str = "cheby.natvis";

/// An object whose `.debug_gdb_scripts` holds [`PYTHON`], for GDB to run
/// when it loads the executable. The section is no part of the program in
/// memory, so `--gc-sections` keeps it.
///
/// # Errors
///
/// [`LinkError::Object`] when the object cannot be written.
pub(crate) fn gdb_object(arch: Arch) -> Result<Vec<u8>, LinkError> {
    /// The kind of an entry that is a script's name, a line end and its text.
    const SECTION_SCRIPT_ID_PYTHON_TEXT: u8 = 4;
    let architecture = match arch {
        Arch::X86_64 => Architecture::X86_64,
        Arch::Aarch64 => Architecture::Aarch64,
    };
    let mut object = Object::new(BinaryFormat::Elf, architecture, Endianness::Little);
    object.add_file_symbol(OBJECT_NAME.as_bytes().to_vec());
    let section = object.add_section(
        Vec::new(),
        b".debug_gdb_scripts".to_vec(),
        SectionKind::Debug,
    );
    let mut entry = vec![SECTION_SCRIPT_ID_PYTHON_TEXT];
    entry.extend(b"cheby_debug\n");
    entry.extend(PYTHON.as_bytes());
    entry.push(0);
    object.append_section_data(section, &entry, 1);
    write(&object)
}

/// An object for the machine of `like`, another object of the link, with the
/// `CodeView` of [`TABLE`]: the archive has none (D-3213), and natvis reads
/// no variable without a type.
///
/// # Errors
///
/// [`LinkError::Object`] when `like` is no COFF object for a machine that
/// `cheby` links for, or the object cannot be written.
pub(crate) fn windows_object(like: &[u8]) -> Result<Vec<u8>, LinkError> {
    let architecture = match like.get(..2) {
        Some([0x64, 0x86]) => Architecture::X86_64,
        Some([0x64, 0xaa]) => Architecture::Aarch64,
        Some(_) | None => {
            return Err(LinkError::Object(
                "the debuggers' object (D-3220): an object for no machine of Windows".to_owned(),
            ));
        }
    };
    let view = codeview::table(TABLE)?;
    let mut object = Object::new(BinaryFormat::Coff, architecture, Endianness::Little);
    let table = object.add_symbol(Symbol {
        name: TABLE.as_bytes().to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Data,
        scope: SymbolScope::Unknown,
        weak: false,
        section: SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    let mut add = |name: &str, bytes: &[u8]| {
        let id = object.add_section(Vec::new(), name.as_bytes().to_vec(), SectionKind::Debug);
        object.append_section_data(id, bytes, 4);
        id
    };
    add(".debug$T", &view.types);
    let symbols = add(".debug$S", &view.symbols.bytes);
    for place in &view.symbols.places {
        let at = u64::from(place.at);
        for (offset, kind, size) in [
            (at, RelocationKind::SectionOffset, 32),
            (at.saturating_add(4), RelocationKind::SectionIndex, 16),
        ] {
            let relocation = Relocation {
                offset,
                symbol: table,
                addend: 0,
                flags: RelocationFlags::Generic {
                    kind,
                    encoding: RelocationEncoding::Generic,
                    size,
                },
            };
            object
                .add_relocation(symbols, relocation)
                .map_err(|e| LinkError::Object(e.to_string()))?;
        }
    }
    write(&object)
}

fn write(object: &Object<'_>) -> Result<Vec<u8>, LinkError> {
    object.write().map_err(|e| LinkError::Object(e.to_string()))
}

/// The name of the module in the `.dSYM` of the executable `name`, without
/// `.py`: LLDB looks for the executable's name with `_` for `.`, `-` and a
/// space, and with one before a word that Python reserves.
pub(crate) fn lldb_module(name: &OsStr) -> String {
    const RESERVED: [&str; 35] = [
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield",
    ];
    let name = name.to_string_lossy().replace(['.', '-', ' '], "_");
    if RESERVED.contains(&name.as_str()) {
        format!("_{name}")
    } else {
        name
    }
}

#[cfg(test)]
#[path = "debuggers_tests.rs"]
mod tests;
