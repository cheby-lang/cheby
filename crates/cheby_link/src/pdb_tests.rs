//! Tests of the PDB of an executable for Windows (D-3211): the whole link
//! with `lld` alone, as `cheby build` runs it, on every host, from the
//! objects of test records and a runtime of stubs. The PDB is read back with
//! `pdb2`.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the symbols it reads"
)]

use std::ffi::OsStr;
use std::io::Cursor;
use std::path::Path;

use ::object::read::coff::CoffFile;
use ::object::read::{Object as _, ObjectSymbol as _};
use ::object::write;
use ::object::{
    BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind, SymbolFlags,
    SymbolKind, SymbolScope,
};

use pdb2::{FallibleIterator as _, IdData, LineInfo, PDB, SymbolData, TypeData};

use cheby_codegen_clif::record::{CodeRecord, SymbolLinkage};
use cheby_codegen_clif::{SourceRow, mangle};

use crate::coff_tests::{arch, entries_calling, runtime, windows_isa};
use crate::dsym::DebugRecords;
use crate::dwarf::DebugInfo;
use crate::link::{LinkJob, LldLine, link_with};
use crate::macho_tests::{TestDir, rust_lld};
use crate::object::replay_with;
use crate::object_tests::{code_model_unit, coff_record};
use crate::program::{PROGRAM_OBJECT_NAME, program_object};
use crate::program_tests::{entries, spec};
use crate::{debuggers, dwarf_full_tests, pdb};

/// An archive of `members`, with the index that `lld-link` reads.
pub(crate) fn archive(members: &[(&[u8], &[&str])]) -> Vec<u8> {
    fn member(name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            0,
            "",
            "",
            0,
            data.len()
        )
        .into_bytes();
        out.extend_from_slice(data);
        if !data.len().is_multiple_of(2) {
            out.push(b'\n');
        }
        out
    }
    let names: Vec<&str> = members
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    let text: usize = names.iter().map(|name| name.len() + 1).sum();
    let size = 4 + 4 * names.len() + text;
    let mut at = 8 + 60 + size.next_multiple_of(2);
    let mut index = u32::try_from(names.len()).unwrap().to_be_bytes().to_vec();
    let mut bodies = Vec::new();
    for (number, (data, names)) in members.iter().enumerate() {
        for _ in *names {
            index.extend(u32::try_from(at).unwrap().to_be_bytes());
        }
        let body = member(&format!("{number}.obj/"), data);
        at += body.len();
        bodies.extend(body);
    }
    for name in &names {
        index.extend(name.as_bytes());
        index.push(0);
    }
    let mut out = b"!<arch>\n".to_vec();
    out.extend(member("/", &index));
    out.extend(bodies);
    out
}

/// An object whose `mainCRTStartup` jumps to `main`, with `CodeView` that
/// has the path of a machine.
fn start() -> Vec<u8> {
    let mut object = write::Object::new(BinaryFormat::Coff, arch(), Endianness::Little);
    let text = object.section_id(write::StandardSection::Text);
    let (code, offset, encoding, size): (&[u8], _, _, _) = if cfg!(target_arch = "aarch64") {
        (&[0, 0, 0, 0x14], 0, RelocationEncoding::AArch64Call, 26)
    } else {
        (&[0xe9, 0, 0, 0, 0], 1, RelocationEncoding::Generic, 32)
    };
    let at = object.append_section_data(text, code, 16);
    let mut symbol = |name: &str, section, value| {
        object.add_symbol(write::Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section,
            flags: SymbolFlags::None,
        })
    };
    symbol("mainCRTStartup", write::SymbolSection::Section(text), at);
    let main = symbol("main", write::SymbolSection::Undefined, 0);
    object
        .add_relocation(
            text,
            write::Relocation {
                offset: at + offset,
                symbol: main,
                addend: if size == 32 { -4 } else { 0 },
                flags: RelocationFlags::Generic {
                    kind: RelocationKind::Relative,
                    encoding,
                    size,
                },
            },
        )
        .unwrap();
    // S_OBJNAME in a subsection of symbols.
    let path = b"C:\\build\\machine.obj\0\0\0";
    let len = u32::try_from(path.len() + 8).unwrap();
    let mut debug = 4_u32.to_le_bytes().to_vec();
    debug.extend(0xf1_u32.to_le_bytes());
    debug.extend(len.to_le_bytes());
    debug.extend(u16::try_from(len - 2).unwrap().to_le_bytes());
    debug.extend(0x1101_u16.to_le_bytes());
    debug.extend(0_u32.to_le_bytes());
    debug.extend(path);
    let id = object.add_section(
        Vec::new(),
        b".debug$S".to_vec(),
        ::object::SectionKind::Debug,
    );
    object.append_section_data(id, &debug, 4);
    object.write().unwrap()
}

/// Links `record`, the module `app`'s, whose first function `main` calls,
/// into `dir`, and gives the executable and its PDB.
pub(crate) fn build(dir: &Path, record: &CodeRecord, level: DebugInfo) -> (Vec<u8>, Vec<u8>) {
    let callee = record.symbol_at(record.functions[0].symbol).unwrap();
    build_calling(dir, record, level, Some(&callee.name))
}

/// [`build`] with a `main` that calls `callee`, or nothing of the module.
fn build_calling(
    dir: &Path,
    record: &CodeRecord,
    level: DebugInfo,
    callee: Option<&str>,
) -> (Vec<u8>, Vec<u8>) {
    let module = replay_with(record, windows_isa(), "app", level).unwrap();
    let split = record
        .symbols
        .iter()
        .any(|s| s.name == mangle::module_record("app"));
    let records: Vec<String> = split
        .then(|| mangle::module_record("app"))
        .into_iter()
        .collect();
    let program = program_object(
        windows_isa(),
        &spec(&records),
        &callee.map_or_else(|| entries(&[]), entries_calling),
    )
    .unwrap();
    let start = start();
    let formatters = debuggers::windows_object(&module).unwrap();
    let runtime = if level == DebugInfo::Full {
        runtime(&[&module, &program, &start, &formatters])
    } else {
        runtime(&[&module, &program, &start])
    };
    let names: Vec<String> = {
        let file: CoffFile<'_> = CoffFile::parse(&*runtime).unwrap();
        file.symbols()
            .filter(|s| s.is_global() && s.is_definition())
            .map(|s| s.name().unwrap().to_owned())
            .collect()
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let library = dir.join("runtime.lib");
    std::fs::write(
        &library,
        archive(&[(&runtime, &names), (&start, &["mainCRTStartup"])]),
    )
    .unwrap();
    let objects = [
        ("app".to_owned(), module),
        (PROGRAM_OBJECT_NAME.to_owned(), program),
    ];
    let output = dir.join("app.exe");
    let job = LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: &library,
        system: &[],
        output: &output,
        lld: &rust_lld(),
        debug: Some(DebugRecords {
            records: &[],
            level,
        }),
    };
    link_with(&job, LldLine::Coff).unwrap();
    (
        std::fs::read(&output).unwrap(),
        std::fs::read(dir.join("app.pdb")).unwrap(),
    )
}

/// [`dwarf_full_tests::record`] with names that the program object can call.
pub(crate) fn record() -> CodeRecord {
    let mut record = dwarf_full_tests::record();
    for symbol in &mut record.symbols {
        symbol.linkage = SymbolLinkage::Hidden;
    }
    record
}

/// What the PDB `bytes` says of the module's object, a line each: the
/// procedures with their code's length, their lines, their variables with
/// the type and the places, and the inline sites nested in them with their
/// lines, all as offsets in the procedure.
pub(crate) fn read(bytes: &[u8]) -> Vec<String> {
    let mut pdb = PDB::open(Cursor::new(bytes)).unwrap();
    let strings = pdb.string_table().unwrap();
    let ids = pdb.id_information().unwrap();
    let mut names = ids.finder();
    let mut each = ids.iter();
    while each.next().unwrap().is_some() {
        names.update(&each);
    }
    let types = pdb.type_information().unwrap();
    let mut kinds = types.finder();
    let mut each = types.iter();
    while each.next().unwrap().is_some() {
        kinds.update(&each);
    }
    let debug = pdb.debug_information().unwrap();
    let mut modules = debug.modules().unwrap();
    let module = modules.next().unwrap().unwrap();
    assert_eq!(module.module_name(), "0.app.obj");
    let info = pdb.module_info(&module).unwrap().unwrap();
    let program = info.line_program().unwrap();
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = None;
    let mut symbols = info.symbols().unwrap();
    while let Some(symbol) = symbols.next().unwrap() {
        let mut lines: Vec<LineInfo> = Vec::new();
        match symbol.parse().unwrap() {
            SymbolData::Procedure(p) => {
                out.push(format!("proc {} {}", p.name, p.len));
                start = Some(p.offset);
                lines = program.lines_for_symbol(p.offset).collect().unwrap();
                depth = 1;
            }
            SymbolData::InlineSite(site) => {
                let IdData::Function(f) = names.find(site.inlinee).unwrap().parse().unwrap() else {
                    panic!("not a function");
                };
                out.push(format!("{}inline {}", "  ".repeat(depth), f.name));
                depth += 1;
                let mut all = info.inlinees().unwrap();
                let inlinee = all
                    .find(|i| Ok(i.index() == site.inlinee))
                    .unwrap()
                    .unwrap();
                lines = inlinee.lines(start.unwrap(), &site).collect().unwrap();
            }
            SymbolData::Local(local) => {
                let ty = match kinds.find(local.type_index).unwrap().parse().unwrap() {
                    TypeData::Primitive(p) => format!("{:?}", p.kind),
                    TypeData::Class(class) => format!("{} of {}", class.name, class.size),
                    other => panic!("{other:?}"),
                };
                let what = if local.flags.isparam {
                    "param"
                } else {
                    "local"
                };
                out.push(format!("  {what} {}: {ty}", local.name));
            }
            SymbolData::DefRangeRegister(place) => {
                let from = place.range.offset.offset - start.unwrap().offset;
                let to = from + u32::from(place.range.cb_range);
                out.push(format!("    {from}..{to} register"));
            }
            SymbolData::DefRangeRegisterRelative(place) => {
                let from = place.range.offset.offset - start.unwrap().offset;
                let to = from + u32::from(place.range.cb_range);
                out.push(format!(
                    "    {from}..{to} frame{:+}",
                    place.offset_base_pointer
                ));
            }
            SymbolData::InlineSiteEnd | SymbolData::ScopeEnd => depth -= 1,
            _ => {}
        }
        for line in lines {
            let from = line.offset.offset - start.unwrap().offset;
            let file = program.get_file_info(line.file_index).unwrap();
            out.push(format!(
                "{}{from}..{} {}:{}",
                "  ".repeat(depth),
                from + line.length.unwrap(),
                file.name.to_string_lossy(&strings).unwrap(),
                line.line_start
            ));
        }
    }
    assert_eq!(depth, 0);
    out
}

/// Links twice and requires the same bytes, and a PDB without the paths of
/// the build and of the machine that built the runtime (D-3213).
fn build_twice(record: &CodeRecord, level: DebugInfo) -> Vec<u8> {
    let (one, two) = (TestDir::new("pdb-one"), TestDir::new("pdb-the-other"));
    let (exe, pdb) = build(one.path(), record, level);
    let again = build(two.path(), record, level);
    assert!(exe == again.0 && pdb == again.1, "two links differ");
    let lld = rust_lld();
    for bytes in [&exe, &pdb] {
        for path in [
            one.path().to_str().unwrap(),
            std::env::temp_dir().to_str().unwrap(),
            lld.parent().unwrap().to_str().unwrap(),
            "cheby-objects",
            "machine.obj",
        ] {
            let found = bytes.windows(path.len()).any(|w| w == path.as_bytes());
            assert!(!found, "{path}");
        }
    }
    let name = b"app.pdb\0";
    assert!(exe.windows(name.len()).any(|w| w == name));
    pdb
}

/// The lines of every function, in the file that the record names, without
/// anything of the inlined calls.
// @decisions: D-3211, D-3212, D-3213
#[test]
fn pdb_lines() {
    let pdb = build_twice(&record(), DebugInfo::Lines);
    assert_eq!(
        read(&pdb),
        [
            "proc cb$fn$app$f 64",
            "  0..8 src\\main.cheby:3",
            "  8..64 src\\main.cheby:4",
            "proc cb$fn$app$g 32",
            "  0..8 src\\main.cheby:3",
            "  8..32 src\\main.cheby:4",
        ]
    );
}

/// With full debug info the variables and the inlined calls too, as they were
/// nested. The
/// function's own lines name the outermost call where its code is inlined,
/// when its place is in the record's file.
// @decisions: D-3212, D-3215
#[test]
fn pdb_full() {
    let pdb = build_twice(&record(), DebugInfo::Full);
    assert_eq!(
        read(&pdb),
        [
            "proc cb$fn$app$f 64",
            "  0..8 src\\main.cheby:3",
            "  8..64 src\\main.cheby:4",
            "  param count: Quad",
            "    0..20 register",
            "    20..40 frame-8",
            "  param factor: F64",
            "    4..10 register",
            "  local items: List<Int> of 8",
            "  local port: Quad",
            "    40..48 register",
            "  inline app::check",
            "    8..32 src\\main.cheby:4",
            "    inline std::list::map",
            "      16..24 src\\main.cheby:4",
            "proc cb$fn$app$g 32",
            "  0..8 src\\main.cheby:3",
            "  8..32 src\\main.cheby:4",
            "  inline app::check",
            "    4..8 src\\main.cheby:3",
            "    8..12 src\\main.cheby:4",
            "    20..32 src\\main.cheby:4",
        ]
    );
}

/// With full debug info a PDB holds the natvis file and the type of the
/// runtime's table that it reads, and with lines alone neither.
// @decisions: D-3220
#[test]
fn pdb_holds_the_formatters() {
    let table = |bytes: &[u8]| {
        let mut pdb = PDB::open(Cursor::new(bytes)).unwrap();
        let symbols = pdb.global_symbols().unwrap();
        let mut found = Vec::new();
        let mut each = symbols.iter();
        while let Some(symbol) = each.next().unwrap() {
            if let Ok(SymbolData::Data(data)) = symbol.parse() {
                found.push((data.name.to_string().into_owned(), data.type_index.0));
            }
        }
        found
    };
    let holds = |pdb: &[u8]| {
        let natvis = debuggers::NATVIS.as_bytes();
        // The file lies in blocks of 4 KiB, which need not follow each other.
        natvis[..1024]
            .chunks(256)
            .all(|part| pdb.windows(part.len()).any(|w| w == part))
    };
    let full = build_twice(&record(), DebugInfo::Full);
    assert_eq!(table(&full), [("cheby_rt_debug_layouts".to_owned(), 0x23)]);
    assert!(holds(&full));
    let lines = build_twice(&record(), DebugInfo::Lines);
    assert_eq!(table(&lines), []);
    assert!(!holds(&lines));
}

/// The PDB of a program holds the functions that the linker kept, and no
/// other: what describes a function goes with the function's section.
// @decisions: D-3212
#[test]
fn pdb_leaves_out_what_nothing_reaches() {
    let record = with_lines(coff_record(&code_model_unit()));
    let dir = TestDir::new("pdb-reached");
    let f = record
        .symbols
        .iter()
        .find(|s| s.linkage == SymbolLinkage::Hidden && s.name.starts_with("cb$fn$"))
        .unwrap();
    let (_, pdb) = build_calling(dir.path(), &record, DebugInfo::Lines, Some(&f.name));
    let expected: Vec<String> = (1..)
        .zip(&record.functions)
        .flat_map(|(line, function)| {
            let name = &record.symbol_at(function.symbol).unwrap().name;
            let len = function.bytes.len();
            [
                format!("proc {name} {len}"),
                format!("  0..{len} src\\main.cheby:{line}"),
            ]
        })
        .collect();
    assert_eq!(read(&pdb), expected);
    let (_, pdb) = build_calling(dir.path(), &record, DebugInfo::Lines, None);
    assert_eq!(read(&pdb), Vec::<String>::new());
}

/// `record` with a source, and in every function one row, whose line is the
/// function's place.
pub(crate) fn with_lines(mut record: CodeRecord) -> CodeRecord {
    record.source = Some("src/main.cheby".to_owned());
    for (line, function) in (1..).zip(&mut record.functions) {
        function.positions = vec![SourceRow {
            offset: 0,
            line,
            column: 1,
        }];
    }
    record
}

/// The names beside an executable.
// @decisions: D-3211
#[test]
fn pdb_file_names() {
    for (exe, name) in [
        ("app.exe", "app.pdb"),
        ("app.EXE", "app.pdb"),
        ("app", "app.pdb"),
        ("app.v2", "app.v2.pdb"),
    ] {
        assert_eq!(pdb::file_name(OsStr::new(exe)), name);
    }
}

/// An archive without `CodeView`, or with members that are no objects, is
/// left as it is, and only the kind's letter of a section's name changes.
// @decisions: D-3213
#[test]
fn pdb_archive_without_codeview() {
    let start = start();
    let mut one = archive(&[(&start, &["mainCRTStartup"]), (b"text", &[])]);
    let before = one.clone();
    assert_eq!(pdb::without_codeview(&mut one), Ok(true));
    let changed: Vec<(u8, u8)> = before
        .iter()
        .zip(&one)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| (*a, *b))
        .collect();
    assert_eq!(changed, [(b'S', b'X')]);
    // Nothing is left to do, so a link takes the archive as it is.
    assert_eq!(pdb::without_codeview(&mut one), Ok(false));
    let mut none = archive(&[(b"text", &[])]);
    assert_eq!(pdb::without_codeview(&mut none), Ok(false));
}
