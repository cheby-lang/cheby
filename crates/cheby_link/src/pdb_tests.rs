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
use std::path::{Path, PathBuf};

use ::object::pe;
use ::object::read::coff::CoffFile;
use ::object::read::pe::PeFile64;
use ::object::read::{Object as _, ObjectSection as _, ObjectSymbol as _};
use ::object::write;
use ::object::{
    BinaryFormat, Endianness, RelocationEncoding, RelocationFlags, RelocationKind, SectionIndex,
    SymbolFlags, SymbolKind, SymbolScope,
};

use pdb2::{FallibleIterator as _, IdData, LineInfo, PDB, SymbolData, TypeData};

use cheby_codegen_clif::record::{CodeRecord, SymbolLinkage};
use cheby_codegen_clif::{SourceRow, mangle};
use cheby_test_support::cross::parts::{self, Part, difference, differences, excused};
use cheby_test_support::cross::pdb::{checksums_of_no_data, of};
use cheby_test_support::pe::{name_dependent, same_but_for_the_name};

use crate::coff_tests::{arch, entries_calling, runtime, windows_isa};
use crate::dsym::DebugRecords;
use crate::dwarf::DebugInfo;
use crate::dwarf_full_tests::constants_record;
use crate::link::{LinkJob, LldLine, link_with};
use crate::linker::COFF_NAME;
use crate::macho_tests::{TestDir, rust_lld};
use crate::object::replay_with;
use crate::object_tests::{code_model_unit, coff_record};
use crate::program::{PROGRAM_OBJECT_NAME, program_object};
use crate::program_tests::{entries, spec};
use crate::strip::strip_archive;
use crate::{debuggers, dwarf_full_tests, pdb};

/// The directory of the build that made an [`archive`], in the members' names.
const BUILD_DIR: &str = r"C:\bld\";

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
        let body = member(&format!("{BUILD_DIR}{number}.obj/"), data);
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

/// What `object` defines for other objects: its part of an [`archive`]'s
/// index.
fn defined(object: &[u8]) -> Vec<String> {
    let file: CoffFile<'_> = CoffFile::parse(object).unwrap();
    file.symbols()
        .filter(|s| s.is_global() && s.is_definition())
        .map(|s| s.name().unwrap().to_owned())
        .collect()
}

/// An [`archive`] of `object` alone.
pub(crate) fn archive_of(object: &[u8]) -> Vec<u8> {
    let names = defined(object);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    archive(&[(object, &names)])
}

/// The import library of `name` from `dll`: a short import, as those of
/// Microsoft are.
fn import_library(dll: &str, name: &str) -> Vec<u8> {
    let machine = if cfg!(target_arch = "aarch64") {
        pe::IMAGE_FILE_MACHINE_ARM64
    } else {
        pe::IMAGE_FILE_MACHINE_AMD64
    };
    let names = format!("{name}\0{dll}\0");
    let mut member = vec![0, 0, 0xff, 0xff, 0, 0];
    member.extend(machine.0.to_le_bytes());
    member.extend(0_u32.to_le_bytes());
    member.extend(u32::try_from(names.len()).unwrap().to_le_bytes());
    // No hint, and code that is imported by its name.
    member.extend([0, 0, 1 << 2, 0]);
    member.extend(names.into_bytes());
    archive(&[(&member, &[name, &format!("__imp_{name}")])])
}

/// An object that defines `name`, so that [`runtime`] does not.
fn definition(name: &str) -> Vec<u8> {
    let mut object = write::Object::new(BinaryFormat::Coff, arch(), Endianness::Little);
    let text = object.section_id(write::StandardSection::Text);
    object.add_symbol(write::Symbol {
        name: name.as_bytes().to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: write::SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    object.write().unwrap()
}

/// An object whose `mainCRTStartup` jumps to `main`, with its unwind data,
/// with zeroed data and with `CodeView` that has the path of a machine.
fn start() -> Vec<u8> {
    let mut object = write::Object::new(BinaryFormat::Coff, arch(), Endianness::Little);
    let zeroed = object.section_id(write::StandardSection::UninitializedData);
    object.append_section_bss(zeroed, 8, 8);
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
    let start = symbol("start", write::SymbolSection::Section(text), at);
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
    let mut section = |name: &[u8], data: &[u8]| {
        let id = object.add_section(
            Vec::new(),
            name.to_vec(),
            ::object::SectionKind::ReadOnlyData,
        );
        object.append_section_data(id, data, 4);
        id
    };
    // The whole of the function, with nothing to undo.
    let (pdata, typ) = if cfg!(target_arch = "aarch64") {
        let packed = [0, 0, 0, 0, 0b101, 0, 0, 0];
        (section(b".pdata", &packed), pe::IMAGE_REL_ARM64_ADDR32NB)
    } else {
        let entry = [0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0];
        (section(b".pdata", &entry), pe::IMAGE_REL_AMD64_ADDR32NB)
    };
    let mut places = vec![(0, start)];
    if !cfg!(target_arch = "aarch64") {
        let xdata = section(b".xdata", &[1, 0, 0, 0]);
        places.push((4, start));
        places.push((8, object.section_symbol(xdata)));
    }
    for (offset, symbol) in places {
        object
            .add_relocation(
                pdata,
                write::Relocation {
                    offset,
                    symbol,
                    addend: 0,
                    flags: RelocationFlags::Coff { typ },
                },
            )
            .unwrap();
    }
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
    build_against(dir, record, level, callee, "app", None, |archive| archive)
}

/// [`build_calling`] into `<stem>.exe` against what `packaged` makes of the
/// runtime archive. The name `imported` comes from `KERNEL32.dll`.
fn build_against(
    dir: &Path,
    record: &CodeRecord,
    level: DebugInfo,
    callee: Option<&str>,
    stem: &str,
    imported: Option<&str>,
    packaged: impl Fn(Vec<u8>) -> Vec<u8>,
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
    let imports = imported.map(definition);
    let mut objects = vec![module.as_slice(), &program, &start];
    if level == DebugInfo::Full {
        objects.push(&formatters);
    }
    objects.extend(imports.as_deref());
    let runtime = runtime(&objects);
    let names = defined(&runtime);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let library = dir.join("runtime.lib");
    std::fs::write(
        &library,
        packaged(archive(&[
            (&runtime, &names),
            (&start, &["mainCRTStartup"]),
        ])),
    )
    .unwrap();
    let system: Vec<PathBuf> = imported
        .map(|name| {
            let path = dir.join("kernel32.lib");
            std::fs::write(&path, import_library("KERNEL32.dll", name)).unwrap();
            path
        })
        .into_iter()
        .collect();
    let objects = [
        ("app".to_owned(), module),
        (PROGRAM_OBJECT_NAME.to_owned(), program),
    ];
    let output = dir.join(format!("{stem}.exe"));
    let job = LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: &library,
        system: &system,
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
        std::fs::read(dir.join(format!("{stem}.pdb"))).unwrap(),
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
            BUILD_DIR,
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

/// D-3227: the static that stands for a variable that is a constant names
/// memory of the executable that holds its value, a string's the address of
/// the string.
// @decisions: D-3227
#[test]
fn pdb_constants() {
    let mut record = constants_record();
    for symbol in &mut record.symbols {
        symbol.linkage = SymbolLinkage::Hidden;
    }
    let dir = TestDir::new("pdb-constants");
    let (exe, pdb) = build(dir.path(), &record, DebugInfo::Full);
    let exe = PeFile64::parse(&*exe).unwrap();
    let mut pdb = PDB::open(Cursor::new(&pdb)).unwrap();
    let debug = pdb.debug_information().unwrap();
    let app = debug.modules().unwrap().next().unwrap().unwrap();
    let info = pdb.module_info(&app).unwrap().unwrap();
    let mut found = Vec::new();
    let mut symbols = info.symbols().unwrap();
    while let Some(symbol) = symbols.next().unwrap() {
        if let SymbolData::Data(data) = symbol.parse().unwrap() {
            let section = usize::from(data.offset.section);
            let section = exe.section_by_index(SectionIndex(section)).unwrap();
            let at = section.address() + u64::from(data.offset.offset);
            let bytes = section.data_range(at, 8).unwrap().unwrap();
            let value = u64::from_le_bytes(bytes.try_into().unwrap());
            assert!(!data.global);
            found.push((data.name.to_string().into_owned(), value));
        }
    }
    let text = found.iter().find(|(name, _)| name == "text").unwrap().1;
    let bytes = exe
        .sections()
        .find_map(|section| section.data_range(text, 8).unwrap())
        .unwrap();
    assert_eq!(bytes, dwarf_full_tests::TEXT);
    let expected = [
        ("small", 7),
        ("minus", u64::MAX),
        ("half", 0.5_f64.to_bits()),
        ("yes", 1),
        ("text", text),
        ("none", dwarf_full_tests::WORD),
    ];
    assert_eq!(
        found,
        expected.map(|(name, value)| (name.to_owned(), value))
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

/// What `lld-link` says of itself in the PDB `bytes`, names and values, after
/// the name and the file of each object.
fn environment(bytes: &[u8]) -> Vec<String> {
    let mut pdb = PDB::open(Cursor::new(bytes)).unwrap();
    let debug = pdb.debug_information().unwrap();
    let mut modules = debug.modules().unwrap();
    let mut found = Vec::new();
    while let Some(module) = modules.next().unwrap() {
        found.push(module.module_name().into_owned());
        found.push(module.object_file_name().into_owned());
        if module.module_name() != "* Linker *" {
            continue;
        }
        let info = pdb.module_info(&module).unwrap().unwrap();
        let mut symbols = info.symbols().unwrap();
        while let Some(symbol) = symbols.next().unwrap() {
            if let Ok(SymbolData::EnvBlock(block)) = symbol.parse() {
                found.extend(block.rgsz.iter().map(|text| text.to_string().into_owned()));
            }
        }
    }
    found
}

/// The PDB's names of the linker, its directory and its inputs are the same
/// ones on every host, so an executable, which holds a hash of its PDB, is
/// the same bytes (D-2491). No name of an input has a directory, whose `/` or
/// `\` would be the host's for the module of an import library.
// @decisions: D-3254, D-3258
#[test]
fn pdb_names_nothing_of_the_host() {
    let dir = TestDir::new("pdb-host");
    let (level, name) = (DebugInfo::Full, Some("GetTickCount"));
    let link = |archive| archive;
    let (_, pdb) = build_against(dir.path(), &record(), level, name, "app", name, link);
    let found = environment(&pdb);
    let linker = found.iter().position(|name| name == "* Linker *").unwrap();
    let expected = [
        "0.app.obj",
        "0.app.obj",
        "1.cb$program.obj",
        "1.cb$program.obj",
        "cb$debug.o",
        "cb$debug.o",
        "0.obj",
        "libs.0.runtime.lib",
        "1.obj",
        "libs.0.runtime.lib",
        "KERNEL32.dll",
        "libs.1.kernel32.lib",
        "Import:KERNEL32.dll",
        "libs.1.kernel32.lib",
    ];
    assert_eq!(found[..linker], expected);
    let block = &found[linker + 2..];
    let expected = ["cwd", ".", "exe", COFF_NAME, "pdb", "app.pdb", "cmd"];
    assert_eq!(block[..7], expected);
    assert!(block[7].ends_with(" /pdb:app.pdb /natvis:cheby.natvis"));
}

/// The comparison of executables between hosts takes a PDB apart: the parts
/// name what `lld-link` wrote about itself, every module and every file, and a
/// byte that changes is found in its part.
// @decisions: D-3270, D-3271
#[test]
fn pdb_parts_for_the_comparison() {
    let dir = TestDir::new("pdb-parts");
    let record = with_lines(record());
    let (level, name) = (DebugInfo::Lines, Some("GetTickCount"));
    let link = |archive| archive;
    let (_, pdb) = build_against(dir.path(), &record, level, name, "app", name, link);
    let parts = of(&pdb).unwrap();
    let names: Vec<&str> = parts.iter().map(|part| part.name.as_str()).collect();
    for name in [
        "the PDB's `cwd`: .",
        "the PDB's `exe`: lld-link.exe",
        "the PDB's `pdb`: app.pdb",
        "the PDB's module 1.cb$program.obj from 1.cb$program.obj",
        "the PDB's module Import:KERNEL32.dll from libs.1.kernel32.lib",
        "the PDB's header",
        "the PDB's name for edit and continue app.pdb",
        "the PDB's type server map",
        "the PDB's list of modules: the rest",
        "the PDB's stream /names",
    ] {
        assert!(names.contains(&name), "{name}: {names:#?}");
    }
    assert_eq!(names.last(), Some(&"the PDB"));
    assert_eq!(parts.last().unwrap().size, pdb.len());
    // The other command of an lld that names its import library in a
    // directory, of the same length.
    let from = b"libs.1.kernel32.lib";
    let at: Vec<usize> = (0..pdb.len() - from.len())
        .filter(|at| pdb[*at..].starts_with(from))
        .collect();
    let mut other = pdb.clone();
    for at in at {
        other[at + 4] = b'\\';
    }
    let whole = |pdb: &[u8]| {
        let mut parts = of(pdb).unwrap();
        parts.insert(0, parts[parts.len() - 1].clone());
        parts
    };
    let said = differences(&whole(&pdb), &whole(&other));
    assert_eq!(
        said[1],
        "the PDB's module Import:KERNEL32.dll from libs.1.kernel32.lib in one is the PDB's \
         module Import:KERNEL32.dll from libs\\1.kernel32.lib in the other"
    );
    assert!(said[said.len() - 1].starts_with("the PDB ("), "{said:#?}");
    // The one that zeroed data gets depends on the build of `lld`: zlib's
    // checksum of no bytes, or LLVM's own.
    let zeroed = "the PDB's 1 contributions of zeroed data, checksum of the data ";
    let sum = names.iter().find_map(|part| part.strip_prefix(zeroed));
    assert!(matches!(sum, Some("0xffffffff" | "0x0")), "{names:#?}");
    // One that is cut off is an error, wherever the end is.
    for len in (0..pdb.len()).step_by(977) {
        let _ = of(&pdb[..len]);
    }
    assert!(of(&pdb[..4096]).is_err());
}

/// The parts of an executable that has `exe` and `pdb`.
fn parts_of(exe: &[u8], pdb: &[u8]) -> Result<Vec<Part>, String> {
    let dir = TestDir::new("pdb-pair");
    std::fs::write(dir.path().join("app"), exe).unwrap();
    std::fs::write(dir.path().join("app.pdb"), pdb).unwrap();
    parts::of(&dir.path().join("app"))
}

/// `exe` and `pdb` as an `lld` would write them that gives sections without
/// data the checksum `sum`, with `hash` as the first word of the PDB's hash.
fn with_checksum(exe: &[u8], pdb: &[u8], sum: u32, hash: u32) -> (Vec<u8>, Vec<u8>) {
    let (mut exe, mut pdb) = (exe.to_vec(), pdb.to_vec());
    let places = checksums_of_no_data(&pdb).unwrap();
    // Those of the zeroed data of `start`, and of its empty section.
    assert!(places.len() >= 2, "{places:?}");
    for place in places {
        pdb[place].copy_from_slice(&sum.to_le_bytes());
    }
    let id = |bytes: &[u8]| {
        let end = bytes.windows(8).position(|text| text == b"LLD PDB.");
        end.unwrap() - 8
    };
    let hash = hash.to_le_bytes();
    let stamps = name_dependent(&exe).unwrap();
    for stamp in &stamps[..stamps.len() - 1] {
        exe[stamp.clone()].copy_from_slice(&hash);
    }
    for bytes in [&mut exe, &mut pdb] {
        let at = id(bytes);
        bytes[at..at + 4].copy_from_slice(&hash);
    }
    // The PDB has the hash's first word once more, before a count.
    let at = id(&pdb);
    pdb[at - 8..at - 4].copy_from_slice(&hash);
    (exe, pdb)
}

/// The one difference that the comparison allows between a Windows host and
/// another: the checksums of sections without data, one of two values each,
/// and the hashes that follow from them. One step beyond is a difference.
// @decisions: D-3272
#[test]
fn pdb_checksums_of_no_data() {
    let dir = TestDir::new("pdb-checksums");
    let (exe, pdb) = build(dir.path(), &with_lines(record()), DebugInfo::Lines);
    let (exe, pdb) = with_checksum(&exe, &pdb, 0, 1);
    let windows = parts_of(&exe, &pdb).unwrap();
    let (other_exe, other_pdb) = with_checksum(&exe, &pdb, u32::MAX, 2);
    let other = parts_of(&other_exe, &other_pdb).unwrap();
    let count = checksums_of_no_data(&pdb).unwrap().len();
    assert!(difference(&windows, &other).is_some());
    assert_eq!(excused(&windows, &other), Some(count));
    // Not the other way round, and nothing where nothing differs.
    assert_eq!(excused(&other, &windows), None);
    assert_eq!(excused(&windows, &windows), None);
    assert_eq!(excused(&other, &other), None);

    // A third value.
    let (exe_3, pdb_3) = with_checksum(&exe, &pdb, 1, 2);
    assert_eq!(excused(&windows, &parts_of(&exe_3, &pdb_3).unwrap()), None);
    // The two values, but for a section with data: the contribution before the
    // last one of zeroed data in the list of all of them.
    let place = checksums_of_no_data(&pdb).unwrap().pop().unwrap();
    let at = place.start - 28;
    let word = |at: usize| u32::from_le_bytes(pdb[at..at + 4].try_into().unwrap());
    let (size, flags) = (word(at - 12), word(at - 8));
    assert!(
        size > 0 && flags & 0x80 == 0,
        "size {size}, flags {flags:#x}"
    );
    let with_data = |pdb: &[u8], sum: u32| {
        let mut pdb = pdb.to_vec();
        pdb[at..at + 4].copy_from_slice(&sum.to_le_bytes());
        pdb
    };
    let zero = parts_of(&exe, &with_data(&pdb, 0)).unwrap();
    let ones = parts_of(&other_exe, &with_data(&other_pdb, u32::MAX)).unwrap();
    assert_eq!(excused(&zero, &ones), None);
    let zeros = parts_of(&other_exe, &with_data(&other_pdb, 0)).unwrap();
    assert_eq!(excused(&zero, &zeros), Some(count));
    // A byte of the PDB that is no checksum of no data and no hash, all over
    // the file.
    let allowed = {
        let mut places = checksums_of_no_data(&other_pdb).unwrap();
        let end = other_pdb.windows(8).position(|text| text == b"LLD PDB.");
        let id = end.unwrap() - 8;
        places.extend([id..id + 8, id - 8..id - 4]);
        places
    };
    let mut tried = 0;
    for at in (0..other_pdb.len()).step_by(61) {
        if allowed.iter().any(|range| range.contains(&at)) {
            continue;
        }
        let mut changed = other_pdb.clone();
        changed[at] ^= 1;
        let found = parts_of(&other_exe, &changed);
        assert!(
            found.is_err() || excused(&windows, &found.unwrap()).is_none(),
            "byte {at} of the PDB"
        );
        tried += 1;
    }
    assert!(tried > 100);
    // Each byte of the executable.
    let stamps = name_dependent(&other_exe).unwrap();
    for at in 0..other_exe.len() {
        let mut changed = other_exe.clone();
        changed[at] ^= 1;
        let found = parts_of(&changed, &other_pdb);
        assert!(
            found.is_err() || excused(&windows, &found.unwrap()).is_none(),
            "byte {at} of the executable, whose hashes are at {stamps:?}"
        );
    }
}

/// Under another name of the same length an executable differs only in the
/// PDB's name and what follows from it.
// @decisions: D-3255
#[test]
fn pdb_of_another_name() {
    let record = record();
    let callee = record.symbol_at(record.functions[0].symbol).unwrap();
    let dir = TestDir::new("pdb-name");
    let link = |stem: &str| {
        let (level, name) = (DebugInfo::Lines, Some(callee.name.as_str()));
        build_against(dir.path(), &record, level, name, stem, None, |archive| {
            archive
        })
        .0
    };
    let (one, two) = (link("app"), link("two"));
    assert_eq!(same_but_for_the_name(&one, &two), Ok(()));
    assert!(same_but_for_the_name(&one, &one).is_err());
    let mut changed = two;
    *changed.last_mut().unwrap() ^= 1;
    assert!(same_but_for_the_name(&one, &changed).is_err());
}

/// An archive that `cargo xtask dist` stripped links to the same executable
/// and PDB as the one it was made from: the lines and the variables are those
/// of the program's own objects, and the runtime's functions keep their names
/// and their unwind data.
// @decisions: D-3213, D-3222, D-3241
#[test]
fn pdb_of_a_stripped_archive() {
    let record = record();
    let callee = record.symbol_at(record.functions[0].symbol).unwrap();
    let (raw, packaged) = (TestDir::new("pdb-raw"), TestDir::new("pdb-packaged"));
    let link = |dir: &TestDir, packaged: fn(Vec<u8>) -> Vec<u8>| {
        let (level, name) = (DebugInfo::Full, Some(callee.name.as_str()));
        build_against(dir.path(), &record, level, name, "app", None, packaged)
    };
    let from_raw = link(&raw, |archive| archive);
    let (exe, pdb) = link(&packaged, |archive| {
        let stripped = strip_archive(&archive).unwrap().unwrap();
        // Nothing is left to do, so the link takes the archive as it is.
        assert_eq!(strip_archive(&stripped).unwrap(), None);
        stripped
    });
    assert!(exe == from_raw.0 && pdb == from_raw.1, "the links differ");

    let file: PeFile64<'_> = PeFile64::parse(&*exe).unwrap();
    let start = file.entry() - file.relative_address_base();
    let start = u32::try_from(start).unwrap();
    let entry = if cfg!(target_arch = "aarch64") { 8 } else { 12 };
    let unwind = file.section_by_name(".pdata").unwrap();
    let mut described = unwind
        .data()
        .unwrap()
        .chunks_exact(entry)
        .map(|entry| u32::from_le_bytes(entry[..4].try_into().unwrap()));
    assert!(described.any(|address| address == start), "{start:#x}");

    let mut pdb = PDB::open(Cursor::new(&*pdb)).unwrap();
    let globals = pdb.global_symbols().unwrap();
    let mut symbols = globals.iter();
    let mut names = Vec::new();
    while let Some(symbol) = symbols.next().unwrap() {
        if let Ok(SymbolData::Public(public)) = symbol.parse() {
            names.push(public.name.to_string().into_owned());
        }
    }
    assert!(
        names.iter().any(|name| name == "mainCRTStartup"),
        "{names:?}"
    );
}
