//! Tests of how the formatters reach a debugger (D-3220). What they print
//! is checked against the runtime, in `cheby_runtime`'s
//! `debug_table_tests.rs`, and by GDB and LLDB themselves in `cheby_cli`'s
//! `build_dwarf.rs`.

use object::SectionFlags;
use object::read::coff::CoffFile;
use object::read::elf::ElfFile64;
use object::read::{Object as _, ObjectSection as _, ObjectSymbol as _, RelocationTarget};

use super::*;
use crate::coff_tests;

/// The section that GDB runs holds the script under a name, as one entry.
// @decisions: D-3220
#[test]
fn debuggers_gdb_section() {
    for (arch, architecture) in [
        (Arch::X86_64, Architecture::X86_64),
        (Arch::Aarch64, Architecture::Aarch64),
    ] {
        let bytes = gdb_object(arch).unwrap();
        let file: ElfFile64<'_> = ElfFile64::parse(&*bytes).unwrap();
        assert_eq!(file.architecture(), architecture);
        let section = file.section_by_name(".debug_gdb_scripts").unwrap();
        // No part of the program in memory, so no garbage collection drops it.
        assert!(matches!(
            section.flags(),
            SectionFlags::Elf { sh_flags, .. } if sh_flags == object::elf::SectionFlags(0)
        ));
        let text = section.data().unwrap();
        let script = text.strip_prefix(b"\x04cheby_debug\n").unwrap();
        assert_eq!(script.strip_suffix(b"\0").unwrap(), PYTHON.as_bytes());
    }
    assert!(!PYTHON.contains('\0'));
    assert!(PYTHON.is_ascii());
}

/// The object for Windows tells the type of the runtime's table, by a symbol
/// that points at the table.
// @decisions: D-3220
#[test]
fn debuggers_windows_object() {
    let like = Object::new(BinaryFormat::Coff, coff_tests::arch(), Endianness::Little)
        .write()
        .unwrap();
    let bytes = windows_object(&like).unwrap();
    let file: CoffFile<'_> = CoffFile::parse(&*bytes).unwrap();
    assert_eq!(file.architecture(), coff_tests::arch());
    let symbols = file.section_by_name(".debug$S").unwrap();
    // The signature and one subsection of symbols, whose one record is
    // S_GDATA32 of an unsigned integer of 8 bytes.
    let data = symbols.data().unwrap();
    assert_eq!(data[..8], [4, 0, 0, 0, 0xf1, 0, 0, 0]);
    assert_eq!(data[14..20], [0x0d, 0x11, 0x23, 0, 0, 0]);
    assert!(data[26..].starts_with(b"cheby_rt_debug_layouts\0"));
    let places: Vec<(u64, String)> = symbols
        .relocations()
        .map(|(at, relocation)| {
            let RelocationTarget::Symbol(index) = relocation.target() else {
                panic!("a relocation to no symbol");
            };
            let symbol = file.symbol_by_index(index).unwrap();
            assert!(symbol.is_undefined());
            (at, symbol.name().unwrap().to_owned())
        })
        .collect();
    assert_eq!(places, [(20, TABLE.to_owned()), (24, TABLE.to_owned())]);
    let error = windows_object(b"\x7fELF").unwrap_err().to_string();
    assert!(error.contains("no machine of Windows"), "{error}");
}

/// The natvis file names what the PDB and the runtime have.
// @decisions: D-3219
#[test]
fn debuggers_natvis_names() {
    assert!(NATVIS.contains(&format!("<Type Name=\"{VALUE}\">")));
    assert!(NATVIS.contains(&format!("&amp;{TABLE}")));
    assert!(NATVIS.is_ascii());
    // Every element is closed, in order.
    let mut open: Vec<&str> = Vec::new();
    let mut rest = NATVIS;
    while let Some((_, tail)) = rest.split_once('<') {
        let (tag, after) = match tail.strip_prefix("!--") {
            Some(comment) => ("?", comment.split_once("-->").unwrap().1),
            None => tail.split_once('>').unwrap(),
        };
        rest = after;
        if let Some(name) = tag.strip_prefix('/') {
            assert_eq!(open.pop(), Some(name));
        } else if !tag.starts_with('?') && !tag.ends_with('/') {
            open.push(tag.split_whitespace().next().unwrap());
        }
    }
    assert_eq!(open, Vec::<&str>::new());
}

/// Every integer that the natvis file prints asks for its base, since `cdb`
/// and `WinDbg` print an unsigned one in base 16 otherwise. One of 8 bits is
/// widened, as a debugger adds a character to it.
// @decisions: D-3262
#[test]
fn debuggers_natvis_integers_have_a_base() {
    // What is no integer: a Cheby value, whose own text is checked here too, a
    // number with a fraction, a truth value, and text.
    let other = |expression: &str| {
        ["cheby_value", "double", "float", "bool"]
            .iter()
            .any(|name| expression.starts_with(&format!("*({name}*)")))
            || ["s8", "s8b"].iter().any(|text| expression.ends_with(text))
    };
    let braces = NATVIS
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}'));
    // The last part is what follows the last item.
    let ends = NATVIS.matches("</Item>").count();
    let items = NATVIS
        .split("</Item>")
        .take(ends)
        .filter_map(|part| part.rsplit_once('>'))
        .map(|(_, expression)| (expression, ""));
    let mut integers = 0;
    for (expression, _) in braces.chain(items) {
        if other(expression) {
            continue;
        }
        integers += 1;
        assert!(
            expression.ends_with(",d") || expression == "word,x",
            "`{expression}` has no base"
        );
        assert!(
            !expression.starts_with("*(signed char*)")
                && !expression.starts_with("*(unsigned char*)"),
            "`{expression}` may show a character"
        );
    }
    // Seven numbers and an address in lines of text, 17 names of elements and
    // fields, and 19 elements and fields.
    assert_eq!(integers, 44);
}

/// The names under which LLDB looks for the script in a `.dSYM`.
// @decisions: D-3220
#[test]
fn debuggers_lldb_names() {
    for (executable, module) in [
        ("app", "app"),
        ("my-app.v2 x", "my_app_v2_x"),
        ("lambda", "_lambda"),
        ("001_hello", "001_hello"),
    ] {
        assert_eq!(lldb_module(OsStr::new(executable)), module);
    }
}
