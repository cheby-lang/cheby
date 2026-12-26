//! Tests `dsym_*` of the `.dSYM` that a macOS link writes (D-2920 to
//! D-2925): the map file's reader, `Info.plist`, the exchange of an
//! earlier `.dSYM` for the new one, and, with the toolchain's `rust-lld`,
//! a program of two modules linked for arm64 macOS on any Unix host, whose
//! `.dSYM` is read back with `object` and `gimli`: the executable's UUID,
//! segments and symbols, each function at its address in the executable,
//! nothing of a function that the linker dropped, local functions of one
//! name told apart, the inlined call and the variables, no path of the
//! machine, and the same bytes from two directories. `llvm-dwarfdump` and
//! `llvm-objdump` read it too where they are installed.
//!
//! The records hold hand-assembled arm64 code, since Cranelift is built
//! for the host's architecture only (D-936). `lldb` on macOS steps through
//! a real program in `cheby_cli`'s `build_dwarf` tests.

#![cfg(unix)]
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only what it checks"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ::object::macho::{self, MachHeader64};
use ::object::read::macho::{MachHeader as _, Nlist as _, Segment as _};
use ::object::write::{Mangling, Object, Relocation, StandardSection, Symbol, SymbolSection};
use ::object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope,
};
use cranelift_codegen::binemit::Reloc;

use cheby_codegen_clif::SourceRow;
use cheby_codegen_clif::record::{
    CodeRecord, FunctionDebug, RecordContents, RecordData, RecordDataReloc, RecordDebug,
    RecordFunction, RecordReloc, RecordScope, RecordSymbol, RecordUnwind, RecordVar, Repr,
    SymbolKind as RecordKind, SymbolLinkage, VarLoc, VarRange,
};

use crate::LinkError;
use crate::dsym::{DebugRecords, bundle_name, info_plist, install};
use crate::link::{self, LinkJob, LldLine};
use crate::link_map::{Entry, placements};
use crate::macho_tests::{TestDir, rust_lld, test_archive};
use crate::object::DebugInfo;

const LE: Endianness = Endianness::Little;

/// The map file's reader takes the symbols of the link's own objects, with
/// lld's relative names and Apple's absolute ones, and neither the
/// linker's own symbols, nor an archive's, nor what was dropped (D-2922).
// @decisions: D-2922
#[test]
fn dsym_map_is_read() {
    let map = "# Path: prog\n\
               # Arch: arm64\n\
               # Object files:\n\
               [  0] linker synthesized\n\
               [  1] std::io.o\n\
               [  2] /private/tmp/cheby-objects-1-0/app.o\n\
               [ 13] /rt/libcheby_rt_exe.a(app.o)\n\
               # Sections:\n\
               # Address\tSize    \tSegment\tSection\n\
               0x100000400\t0x00000060\t__TEXT\t__text\n\
               # Symbols:\n\
               # Address\tSize    \tFile  Name\n\
               0x100000400\t0x00000020\t[  1] _cb$copy\n\
               0x100000420\t0x00000010\t[  2] _cb$copy\n\
               0x100000430\t0x00000010\t[ 13] _helper\n\
               0x100000440\t0x00000010\t[  2] _a name] with spaces\n\
               0x100000450\t0x0000000C\t[  0] literal string: [  2] x\n\
               not a symbol\n\
               # Dead Stripped Symbols:\n\
               #        \tSize    \tFile  Name\n\
               <<dead>>\t0x00000004\t[  2] _unused\n\
               0x100000460\t0x00000004\t[  2] _unused\n";
    let entry = |address, size| Entry { address, size };
    let expected = BTreeMap::from([
        (("std::io.o", "_cb$copy"), entry(0x1_0000_0400, 0x20)),
        (("app.o", "_cb$copy"), entry(0x1_0000_0420, 0x10)),
        (
            ("app.o", "_a name] with spaces"),
            entry(0x1_0000_0440, 0x10),
        ),
    ]);
    assert_eq!(placements(map).unwrap(), expected);
    let none = placements("# Path: prog\n");
    assert!(matches!(none, Err(LinkError::Object(_))), "{none:?}");
}

/// `Info.plist` is `dsymutil`'s, with the name escaped as XML (D-2925).
#[test]
fn dsym_info_plist_is_pinned() {
    assert_eq!(
        info_plist("a&b<c>"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple Computer//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         \t<dict>\n\
         \t\t<key>CFBundleDevelopmentRegion</key>\n\
         \t\t<string>English</string>\n\
         \t\t<key>CFBundleIdentifier</key>\n\
         \t\t<string>com.apple.xcode.dsym.a&amp;b&lt;c&gt;</string>\n\
         \t\t<key>CFBundleInfoDictionaryVersion</key>\n\
         \t\t<string>6.0</string>\n\
         \t\t<key>CFBundlePackageType</key>\n\
         \t\t<string>dSYM</string>\n\
         \t\t<key>CFBundleSignature</key>\n\
         \t\t<string>????</string>\n\
         \t\t<key>CFBundleShortVersionString</key>\n\
         \t\t<string>1.0</string>\n\
         \t\t<key>CFBundleVersion</key>\n\
         \t\t<string>1</string>\n\
         \t</dict>\n\
         </plist>\n"
    );
}

/// The new `.dSYM` takes the place of what an earlier build left there,
/// and when the executable cannot be moved, the earlier one is back where
/// it was (D-2921).
// @decisions: D-2921
#[test]
fn dsym_replaces_an_earlier_one() {
    let dir = TestDir::new("dsym-install");
    let staging = dir.path().join("staging");
    let stage = || {
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(staging.join("prog.dSYM/Contents")).unwrap();
        std::fs::write(staging.join("prog"), "new").unwrap();
        std::fs::write(staging.join("prog.dSYM/Contents/new"), "new").unwrap();
    };
    let out = dir.path().join("out");
    let (exe, bundle) = (out.join("prog"), out.join("prog.dSYM"));
    std::fs::create_dir_all(bundle.join("Contents")).unwrap();
    std::fs::write(bundle.join("Contents/old"), "old").unwrap();

    // A directory with a file in it is where the executable should go.
    std::fs::create_dir_all(exe.join("sub")).unwrap();
    stage();
    let staged = (staging.join("prog"), staging.join("prog.dSYM"));
    let failed = install(&staged.0, &staged.1, &exe);
    assert!(matches!(failed, Err(LinkError::Io(_))), "{failed:?}");
    assert_eq!(tree(&bundle), [("Contents/old".into(), b"old".to_vec())]);
    std::fs::remove_dir_all(&exe).unwrap();

    install(&staged.0, &staged.1, &exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    assert_eq!(tree(&bundle), [("Contents/new".into(), b"new".to_vec())]);

    // A file there goes too, and so does a symbolic link, not its target.
    std::fs::remove_dir_all(&bundle).unwrap();
    let kept = dir.path().join("kept");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("file"), "kept").unwrap();
    std::os::unix::fs::symlink(&kept, &bundle).unwrap();
    stage();
    install(&staged.0, &staged.1, &exe).unwrap();
    assert_eq!(tree(&bundle), [("Contents/new".into(), b"new".to_vec())]);
    std::fs::remove_dir_all(&staging).unwrap();
    assert_eq!(std::fs::read(kept.join("file")).unwrap(), b"kept");
}

/// Every file under `dir` with its relative path, sorted.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_owned();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

// Instructions of arm64.
const PUSH: u32 = 0xa9bf_7bfd; // stp x29, x30, [sp, #-16]!
const FRAME: u32 = 0x9100_03fd; // mov x29, sp
const CALL: u32 = 0x9400_0000; // bl
const NOP: u32 = 0xd503_201f;
const POP: u32 = 0xa8c1_7bfd; // ldp x29, x30, [sp], #16
const RET: u32 = 0xd65f_03c0;

/// A function of a test's record: its name, its linkage, its instructions,
/// the functions its `bl`s call, in order, its first line, and its debug
/// info.
struct TestFunction {
    name: &'static str,
    linkage: SymbolLinkage,
    code: Vec<u32>,
    calls: Vec<&'static str>,
    line: u32,
    debug: FunctionDebug,
}

fn function(
    name: &'static str,
    linkage: SymbolLinkage,
    calls: &[&'static str],
    line: u32,
) -> TestFunction {
    let mut code = vec![PUSH, FRAME];
    code.extend(calls.iter().map(|_| CALL));
    code.extend([NOP, POP, RET]);
    TestFunction {
        name,
        linkage,
        code,
        calls: calls.to_vec(),
        line,
        debug: FunctionDebug::default(),
    }
}

/// The record of a module whose source is `source`: each function has a
/// row at its start and one, a line further, at its third instruction.
fn record(source: &str, functions: Vec<TestFunction>) -> CodeRecord {
    let mut symbols: Vec<RecordSymbol> = functions
        .iter()
        .map(|f| RecordSymbol {
            name: f.name.to_owned(),
            kind: RecordKind::Function,
            linkage: f.linkage,
        })
        .collect();
    let debug: Vec<FunctionDebug> = functions.iter().map(|f| f.debug.clone()).collect();
    let functions = functions
        .into_iter()
        .zip(0..)
        .map(|(f, symbol)| {
            let mut calls = f.calls.iter();
            let mut relocs = Vec::new();
            for (word, at) in f.code.iter().zip((0..).step_by(4)) {
                if *word == CALL {
                    let callee = *calls.next().unwrap();
                    let index = symbols
                        .iter()
                        .position(|s| s.name == callee)
                        .unwrap_or_else(|| {
                            symbols.push(RecordSymbol {
                                name: callee.to_owned(),
                                kind: RecordKind::Function,
                                linkage: SymbolLinkage::Import,
                            });
                            symbols.len() - 1
                        });
                    relocs.push(RecordReloc {
                        offset: at,
                        kind: Reloc::Arm64Call,
                        symbol: u32::try_from(index).unwrap(),
                        addend: 0,
                    });
                }
            }
            let row = |offset, line| SourceRow {
                offset,
                line,
                column: 3,
            };
            RecordFunction {
                symbol,
                align: 4,
                bytes: f.code.iter().flat_map(|w| w.to_le_bytes()).collect(),
                relocs,
                positions: vec![row(0, f.line), row(8, f.line + 1)],
            }
        })
        .collect();
    CodeRecord {
        symbols,
        functions,
        data: Vec::new(),
        source: Some(source.to_owned()),
        profile: cheby_mir::Profile::Debug,
        debug: RecordDebug::of(&debug),
        unwind: RecordUnwind::default(),
    }
}

/// `record` as an arm64 Mach-O object, as `object::replay` writes it on an
/// aarch64 host.
fn object_of(record: &CodeRecord) -> Vec<u8> {
    let mut obj = Object::new(
        BinaryFormat::MachO,
        Architecture::Aarch64,
        Endianness::Little,
    );
    obj.set_mangling(Mangling::None);
    obj.set_subsections_via_symbols();
    let text = obj.section_id(StandardSection::Text);
    let ids: Vec<_> = record
        .symbols
        .iter()
        .map(|symbol| {
            obj.add_symbol(Symbol {
                name: format!("_{}", symbol.name).into_bytes(),
                value: 0,
                size: 0,
                kind: SymbolKind::Text,
                scope: match symbol.linkage {
                    SymbolLinkage::Local => SymbolScope::Compilation,
                    SymbolLinkage::Import => SymbolScope::Unknown,
                    _ => SymbolScope::Linkage,
                },
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            })
        })
        .collect();
    let constants = obj.section_id(StandardSection::ReadOnlyData);
    let pointers = obj.section_id(StandardSection::ReadOnlyDataWithRel);
    for data in &record.data {
        let section = if data.relocs.is_empty() {
            constants
        } else {
            pointers
        };
        let id = ids[usize::try_from(data.symbol).unwrap()];
        let RecordContents::Bytes(bytes) = &data.contents else {
            panic!("{data:?}");
        };
        let at = obj.add_symbol_data(id, section, bytes, data.align.unwrap());
        for reloc in &data.relocs {
            obj.add_relocation(
                section,
                Relocation {
                    offset: at + u64::from(reloc.offset),
                    symbol: ids[usize::try_from(reloc.symbol).unwrap()],
                    addend: reloc.addend,
                    flags: RelocationFlags::MachO {
                        r_type: macho::ARM64_RELOC_UNSIGNED,
                        r_pcrel: false,
                        r_length: 3,
                    },
                },
            )
            .unwrap();
        }
        // No code here names it, as a program's does.
        let SymbolFlags::MachO { n_desc, .. } = obj.symbol_flags_mut(id) else {
            panic!("not a Mach-O symbol");
        };
        *n_desc = macho::N_NO_DEAD_STRIP;
    }
    for function in &record.functions {
        let id = ids[usize::try_from(function.symbol).unwrap()];
        let at = obj.add_symbol_data(id, text, &function.bytes, function.align);
        for reloc in &function.relocs {
            obj.add_relocation(
                text,
                Relocation {
                    offset: at + u64::from(reloc.offset),
                    symbol: ids[usize::try_from(reloc.symbol).unwrap()],
                    addend: 0,
                    flags: RelocationFlags::MachO {
                        r_type: macho::ARM64_RELOC_BRANCH26,
                        r_pcrel: true,
                        r_length: 2,
                    },
                },
            )
            .unwrap();
        }
    }
    obj.write().unwrap()
}

const APP_MAIN: &str = "cb$fn$app$main";
const SCALED: &str = "cb$fn$app$scaled";
const UNUSED: &str = "cb$fn$app$unused";
const PRINTLN: &str = "cb$fn$std::io$println";
const COPY: &str = "cb$drop$copy";
const ORPHAN: &str = "cb$drop$orphan";
/// A data object of `app`, and its place among the record's symbols.
const TEXT: &str = "cb$str$app$0";
const TEXT_SYMBOL: u32 = 6;
/// The module record of `app`, the symbol after it.
const MODULE: &str = "cb$mod$app";

/// The modules of the test program. `app`'s `main` calls `scaled`, which
/// calls `std::io`'s `println` and `app`'s own copy of a local function;
/// `println` calls `std::io`'s copy. Nothing calls `unused`, and nothing
/// that is linked calls `app`'s copy of `orphan`, while `println` calls
/// `std::io`'s. No function of `std::math` is called.
fn modules() -> Vec<(&'static str, CodeRecord)> {
    use SymbolLinkage::{Export, Local};
    let mut scaled = function(SCALED, Export, &[PRINTLN, COPY], 11);
    let range = |start, end, loc| VarRange { start, end, loc };
    let var = |name: &str, ty: &str, repr, param, ranges| RecordVar {
        name: name.to_owned(),
        ty: ty.to_owned(),
        repr,
        param,
        ranges,
    };
    scaled.debug = FunctionDebug {
        scopes: vec![RecordScope {
            name: "app::twice".to_owned(),
            parent: 0,
            call: Some("src/main.cheby:12:17".to_owned()),
            tail: false,
        }],
        scope_rows: vec![(8, 1), (16, 0)],
        vars: vec![
            var(
                "count",
                "Int",
                Repr::Int,
                true,
                vec![
                    range(0, 8, VarLoc::Reg(0)),
                    range(8, 24, VarLoc::Frame(-24)),
                ],
            ),
            var("product", "Float", Repr::Float, false, Vec::new()),
            var(
                "text",
                "String",
                Repr::Value,
                false,
                vec![range(0, 24, VarLoc::Object(TEXT_SYMBOL))],
            ),
        ],
    };
    let mut app = record(
        "src/main.cheby",
        vec![
            function(UNUSED, Export, &[ORPHAN], 90),
            function(ORPHAN, Local, &[], 80),
            function(COPY, Local, &[], 60),
            scaled,
            function(APP_MAIN, Export, &[SCALED], 5),
        ],
    );
    assert_eq!(app.symbols.len(), usize::try_from(TEXT_SYMBOL).unwrap());
    app.symbols.push(RecordSymbol {
        name: TEXT.to_owned(),
        kind: RecordKind::Data { writable: false },
        linkage: Local,
    });
    app.data.push(RecordData {
        symbol: TEXT_SYMBOL,
        align: Some(8),
        contents: RecordContents::Bytes(b"a string".to_vec()),
        relocs: Vec::new(),
    });
    // Its module record, with one string and no table else.
    app.symbols.push(RecordSymbol {
        name: MODULE.to_owned(),
        kind: RecordKind::Data { writable: false },
        linkage: SymbolLinkage::Hidden,
    });
    let mut bytes = vec![0; 128 + 8];
    bytes[0] = 8;
    app.data.push(RecordData {
        symbol: TEXT_SYMBOL + 1,
        align: Some(8),
        contents: RecordContents::Bytes(bytes),
        relocs: vec![RecordDataReloc {
            offset: 8,
            symbol: TEXT_SYMBOL + 1,
            addend: 128,
        }],
    });
    let io = record(
        "std/io.cheby",
        vec![
            function(ORPHAN, Local, &[], 80),
            function(COPY, Local, &[], 60),
            function(PRINTLN, Export, &[COPY, ORPHAN], 31),
        ],
    );
    let math = record(
        "std/math.cheby",
        vec![function("cb$fn$std::math$abs", Export, &[], 7)],
    );
    vec![("app", app), ("std::io", io), ("std::math", math)]
}

/// Links [`modules`] for macOS into `<dir>/<name>` with the debug info of
/// `level`, and gives the executable and the file in its `.dSYM`.
fn link_program(dir: &Path, name: &str, level: DebugInfo) -> (Vec<u8>, Vec<u8>) {
    let modules = modules();
    let mut objects: Vec<(String, Vec<u8>)> = modules
        .iter()
        .map(|(path, record)| ((*path).to_owned(), object_of(record)))
        .collect();
    let program = record(
        "",
        vec![function(
            "main",
            SymbolLinkage::Export,
            &[APP_MAIN, "helper"],
            1,
        )],
    );
    objects.push(("cb$program".to_owned(), object_of(&program)));
    let records: Vec<(&str, &CodeRecord)> = modules.iter().map(|(p, r)| (*p, r)).collect();
    std::fs::create_dir_all(dir).unwrap();
    let archive = dir.join("libtest.a");
    std::fs::write(&archive, test_archive()).unwrap();
    let output = dir.join(name);
    let lld = rust_lld();
    let job = LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: &archive,
        system: &[],
        output: &output,
        lld: &lld,
        debug: Some(DebugRecords {
            records: &records,
            level,
        }),
    };
    link::link_with(&job, LldLine::MachO).unwrap();
    std::fs::remove_file(&archive).unwrap();
    let bundle = output.with_file_name(bundle_name(name.as_ref()));
    let dsym = bundle.join("Contents/Resources/DWARF").join(name);
    (
        std::fs::read(&output).unwrap(),
        std::fs::read(dsym).unwrap(),
    )
}

/// What both files hold of the program.
#[derive(Debug, Default, PartialEq)]
struct Image {
    uuid: Vec<u8>,
    build_version: Vec<u8>,
    /// Each segment's and section's name with its address and size, but
    /// `__LINKEDIT`'s and `__DWARF`'s.
    places: Vec<(String, u64, u64)>,
    /// Each symbol's name, type, section and value.
    symbols: Vec<(String, u8, u8, u64)>,
}

/// Reads `bytes`, a file of type `filetype`.
fn image(bytes: &[u8], filetype: macho::FileType) -> Image {
    let header = MachHeader64::<Endianness>::parse(bytes, 0).unwrap();
    assert_eq!(header.filetype(LE), filetype);
    assert_eq!(header.cputype(LE), macho::CPU_TYPE_ARM64);
    let text = |name: &[u8; 16]| -> String {
        String::from_utf8_lossy(name)
            .trim_end_matches('\0')
            .to_owned()
    };
    let mut out = Image::default();
    let mut commands = header.load_commands(LE, bytes, 0).unwrap();
    while let Some(command) = commands.next().unwrap() {
        match command.cmd() {
            macho::LC_UUID => out.uuid = command.raw_data().to_vec(),
            macho::LC_BUILD_VERSION => out.build_version = command.raw_data().to_vec(),
            _ => {}
        }
        if let Some((segment, data)) = command.segment_64().unwrap() {
            let name = text(&segment.segname);
            if name == "__LINKEDIT" || name == "__DWARF" {
                continue;
            }
            out.places
                .push((name, segment.vmaddr.get(LE), segment.vmsize.get(LE)));
            for section in segment.sections(LE, data).unwrap() {
                out.places.push((
                    text(&section.sectname),
                    section.addr.get(LE),
                    section.size.get(LE),
                ));
                if filetype == macho::MH_DSYM {
                    assert_eq!(section.offset.get(LE), 0, "a section with contents");
                }
            }
        }
        if let Some(symtab) = command.symtab().unwrap() {
            let table = symtab.symbols::<MachHeader64<Endianness>, _>(LE, bytes);
            let table = table.unwrap();
            for symbol in table.iter() {
                let name = symbol.name(LE, table.strings()).unwrap();
                out.symbols.push((
                    String::from_utf8_lossy(name).into_owned(),
                    symbol.n_type.0,
                    symbol.n_sect,
                    symbol.n_value.get(LE),
                ));
            }
        }
    }
    out
}

/// A compile unit of a `.dSYM`, as the tests compare it.
#[derive(Debug, Default)]
struct Unit {
    /// Each subprogram with code: its name and its code's range.
    functions: BTreeMap<String, (u64, u64)>,
    /// The unit's ranges, sorted.
    ranges: Vec<(u64, u64)>,
    /// What `.debug_aranges` gives the unit, sorted.
    aranges: Vec<(u64, u64)>,
    /// Every row: its address and its line, or `None` at a sequence's end.
    rows: Vec<(u64, Option<u64>)>,
    /// The tag and name of each entry below a subprogram, with its range
    /// or its locations' ranges.
    inner: Vec<Inner>,
}

type Inner = (String, String, Vec<(u64, u64)>);

/// The units of the `.dSYM` file `bytes`, by name.
fn units(bytes: &[u8]) -> BTreeMap<String, Unit> {
    use ::object::{Object as _, ObjectSection as _};
    let file = ::object::File::parse(bytes).unwrap();
    let dwarf = gimli::DwarfSections::load(|id| {
        let name = id.name().replacen('.', "__", 1);
        let data = file
            .section_by_name_bytes(name.as_bytes())
            .map_or(&[][..], |s| s.data().unwrap());
        Ok::<_, gimli::Error>(data)
    })
    .unwrap();
    let dwarf = dwarf.borrow(|data| gimli::EndianSlice::new(data, gimli::LittleEndian));
    let mut out = BTreeMap::new();
    let mut headers = dwarf.units();
    while let Some(header) = headers.next().unwrap() {
        let unit = dwarf.unit(header).unwrap();
        let mut read = Unit::default();
        let mut ranges = dwarf.unit_ranges(&unit).unwrap();
        while let Some(range) = ranges.next().unwrap() {
            read.ranges.push((range.begin, range.end));
        }
        read.ranges.sort_unstable();
        let mut sets = dwarf.debug_aranges.headers();
        while let Some(set) = sets.next().unwrap() {
            if Some(set.debug_info_offset()) == header.debug_info_offset() {
                let mut entries = set.entries();
                while let Some(entry) = entries.next().unwrap() {
                    let range = entry.range();
                    read.aranges.push((range.begin, range.end));
                }
            }
        }
        read.aranges.sort_unstable();
        let mut rows = unit.line_program.clone().unwrap().rows();
        while let Some((_, row)) = rows.next_row().unwrap() {
            let line = row.line().map(std::num::NonZero::get);
            read.rows
                .push((row.address(), line.filter(|_| !row.end_sequence())));
        }
        let name_of = |entry: &gimli::DebuggingInformationEntry<_>| {
            let value = entry.attr_value(gimli::DW_AT_name)?;
            let text = dwarf.attr_string(&unit, value).unwrap();
            Some(text.to_string_lossy().into_owned())
        };
        let mut unit_name = String::new();
        let mut entries = unit.entries();
        while let Some(entry) = entries.next_dfs().unwrap() {
            let name = name_of(entry).or_else(|| {
                let origin = entry.attr_value(gimli::DW_AT_abstract_origin)?;
                let gimli::AttributeValue::UnitRef(offset) = origin else {
                    panic!("{origin:?}");
                };
                name_of(&unit.entry(offset).unwrap())
            });
            let name = name.unwrap_or_default();
            let mut places = Vec::new();
            if let Some(value) = entry.attr_value(gimli::DW_AT_location) {
                let mut locations = dwarf.attr_locations(&unit, value).unwrap().unwrap();
                while let Some(location) = locations.next().unwrap() {
                    places.push((location.range.begin, location.range.end));
                }
            } else {
                let mut ranges = dwarf.die_ranges(&unit, entry).unwrap();
                while let Some(range) = ranges.next().unwrap() {
                    places.push((range.begin, range.end));
                }
            }
            match entry.tag() {
                gimli::DW_TAG_compile_unit => {
                    assert!(entry.attr_value(gimli::DW_AT_comp_dir).is_none());
                    unit_name = name;
                }
                gimli::DW_TAG_subprogram => {
                    if let Some(&range) = places.first() {
                        assert!(read.functions.insert(name, range).is_none());
                    }
                }
                gimli::DW_TAG_base_type | gimli::DW_TAG_typedef => {}
                tag => read.inner.push((tag.to_string(), name, places)),
            }
        }
        assert!(out.insert(unit_name, read).is_none());
    }
    out
}

/// The `.dSYM` is three files beside the executable (D-2920), the last the
/// formatters for full debug info (D-3220), holds no path
/// of the machine and no name of dropped code, and a link in another
/// directory writes the same bytes (D-934, D-2925).
// @decisions: D-934, D-2482, D-2920, D-2925, D-3220
#[test]
fn dsym_is_the_same_from_every_directory() {
    let dir = TestDir::new("dsym");
    let (exe, dsym) = link_program(&dir.path().join("a"), "prog", DebugInfo::Full);
    let again = link_program(&dir.path().join("b/deeper"), "prog", DebugInfo::Full);
    assert!(exe == again.0, "two executables differ");
    assert_eq!(
        tree(&dir.path().join("a")),
        tree(&dir.path().join("b/deeper"))
    );
    let files: Vec<PathBuf> = tree(&dir.path().join("a"))
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        files,
        [
            Path::new("prog"),
            Path::new("prog.dSYM/Contents/Info.plist"),
            Path::new("prog.dSYM/Contents/Resources/DWARF/prog"),
            Path::new("prog.dSYM/Contents/Resources/Python/prog.py"),
        ]
    );
    link_program(&dir.path().join("lines"), "prog", DebugInfo::Lines);
    assert_eq!(tree(&dir.path().join("lines")).len(), 3, "no formatters");
    let text = String::from_utf8_lossy(&dsym);
    for path in [
        &*dir.path().to_string_lossy(),
        &*std::env::temp_dir().to_string_lossy(),
        "cheby-objects",
        "cheby-link",
        env!("CARGO_MANIFEST_DIR"),
    ] {
        assert!(!text.contains(path), "the .dSYM names `{path}`");
    }
    for dropped in ["unused", "abs", "math"] {
        assert!(!text.contains(dropped), "the .dSYM names `{dropped}`");
    }
}

/// D3's done-when on every Unix host (D-2482): the `.dSYM` belongs to its
/// executable, by its UUID, segments and symbols; its DWARF has each
/// function that is linked at its address, and nothing of one that is
/// dropped (D-2922, D-2923); two functions of one name are each their own
/// module's; and full debug info has the inlined call and the variables at
/// linked addresses, and line tables neither.
// @decisions: D-2482, D-2920, D-2922, D-2923, D-2924, D-2925, D-3227, D-3261
#[test]
fn dsym_describes_the_linked_program() {
    let dir = TestDir::new("dsym-units");
    let (exe, dsym) = link_program(dir.path(), "prog", DebugInfo::Full);
    let linked = image(&exe, macho::MH_EXECUTE);
    assert!(!linked.uuid.is_empty() && !linked.build_version.is_empty());
    assert_eq!(linked, image(&dsym, macho::MH_DSYM));

    let units = units(&dsym);
    let sources: Vec<&str> = units.keys().map(String::as_str).collect();
    assert_eq!(sources, ["src/main.cheby", "std/io.cheby"]);
    let (app, io) = (&units["src/main.cheby"], &units["std/io.cheby"]);
    let functions = |unit: &Unit| -> Vec<String> { unit.functions.keys().cloned().collect() };
    assert_eq!(functions(app), [COPY, APP_MAIN, SCALED]);
    assert_eq!(functions(io), [COPY, ORPHAN, PRINTLN]);
    let symbol = |name: &str| -> Vec<u64> {
        let name = format!("_{name}");
        let named = linked.symbols.iter().filter(|s| s.0 == name);
        named.map(|s| s.3).collect()
    };
    for (unit, name) in [(app, APP_MAIN), (app, SCALED), (io, PRINTLN), (io, ORPHAN)] {
        assert_eq!(symbol(name), [unit.functions[name].0], "{name}");
    }
    // Which copy is whose shows in the calls: `scaled`'s second one and
    // `println`'s first.
    let mut copies = symbol(COPY);
    copies.sort_unstable();
    let mut described = vec![app.functions[COPY].0, io.functions[COPY].0];
    let callee = |caller: u64, call: u64| call_target(&exe, caller + 8 + 4 * call);
    assert_eq!(callee(app.functions[SCALED].0, 1), described[0]);
    assert_eq!(callee(io.functions[PRINTLN].0, 0), described[1]);
    assert_eq!(callee(app.functions[SCALED].0, 0), io.functions[PRINTLN].0);
    described.sort_unstable();
    assert_eq!(copies, described);
    assert_ne!(copies[0], copies[1]);

    for (unit, first_lines) in [
        (app, [(COPY, 60), (APP_MAIN, 5), (SCALED, 11)]),
        (io, [(COPY, 60), (ORPHAN, 80), (PRINTLN, 31)]),
    ] {
        let mut ranges: Vec<(u64, u64)> = unit.functions.values().copied().collect();
        ranges.sort_unstable();
        assert_eq!(unit.ranges, ranges);
        // `lldb` finds the unit of an address through these alone (D-2927).
        assert_eq!(unit.aranges, ranges);
        let mut rows: Vec<(u64, Option<u64>)> = first_lines
            .iter()
            .flat_map(|&(name, line)| {
                let (start, end) = unit.functions[name];
                [
                    (start, Some(line)),
                    (start + 8, Some(line + 1)),
                    (end, None),
                ]
            })
            .collect();
        rows.sort_unstable();
        let mut read = unit.rows.clone();
        read.sort_unstable();
        assert_eq!(read, rows);
    }
    let at = app.functions[SCALED].0;
    let entry =
        |tag: &str, name: &str, places: Vec<(u64, u64)>| (tag.to_owned(), name.to_owned(), places);
    assert_eq!(
        app.inner,
        [
            entry(
                "DW_TAG_formal_parameter",
                "count",
                vec![(at, at + 8), (at + 8, at + 24)]
            ),
            entry("DW_TAG_variable", "product", Vec::new()),
            entry("DW_TAG_variable", "text", vec![(at, at + 24)]),
            entry(
                "DW_TAG_inlined_subroutine",
                "app::twice",
                vec![(at + 8, at + 16)]
            ),
        ]
    );

    // A constant is as far from the module record's strings as the linker
    // put it, and the record's pointer names the strings (D-3227, D-3261).
    let (text, module) = (symbol(TEXT), symbol(MODULE));
    assert_eq!((text.len(), module.len()), (1, 1));
    let place = [
        &[0x03][..],
        &(module[0] + 8).to_le_bytes(),
        &[0x06, 0x03],
        &text[0].to_le_bytes(),
        &[0x22, 0x03],
        &(module[0] + 128).to_le_bytes(),
        &[0x1c, 0x9f],
    ]
    .concat();
    assert!(dsym.windows(place.len()).any(|bytes| bytes == place));

    // Line tables only, over the `.dSYM` of the build before.
    let (same, lines) = link_program(dir.path(), "prog", DebugInfo::Lines);
    assert!(same == exe, "the debug info changed the executable");
    let lines = self::units(&lines);
    let app_lines = &lines["src/main.cheby"];
    assert_eq!(app_lines.functions, app.functions);
    assert_eq!(app_lines.rows, app.rows);
    assert!(app_lines.inner.is_empty(), "{:?}", app_lines.inner);
}

/// The target of the `bl` at `address` of the executable `exe`.
fn call_target(exe: &[u8], address: u64) -> u64 {
    use ::object::{Object as _, ObjectSection as _};
    let file = ::object::File::parse(exe).unwrap();
    let text = file.section_by_name("__text").unwrap();
    let word = text.data_range(address, 4).unwrap().unwrap();
    let word = u32::from_le_bytes(word.try_into().unwrap());
    assert_eq!(word >> 26, CALL >> 26, "a `bl` at {address:#x}");
    // The low 26 bits, sign-extended, times 4.
    let offset = i64::from((word << 6).cast_signed() >> 6) * 4;
    address.checked_add_signed(offset).unwrap()
}

/// LLVM's tools read the `.dSYM`: `llvm-dwarfdump --verify` finds no
/// error in its DWARF, and `llvm-objdump` reads its load commands and
/// symbols. Each runs where it is installed, as in D-2650.
#[test]
fn dsym_passes_llvm() {
    let dir = TestDir::new("dsym-llvm");
    for level in [DebugInfo::Lines, DebugInfo::Full] {
        link_program(dir.path(), "prog", level);
        let bundle = dir.path().join("prog.dSYM");
        let file = bundle.join("Contents/Resources/DWARF/prog");
        for (tool, args, expected) in [
            ("llvm-dwarfdump", &["--verify"][..], "No errors."),
            (
                "llvm-objdump",
                &["--macho", "--private-headers", "--syms"][..],
                "DSYM",
            ),
        ] {
            let Some(path) = llvm_tool(tool) else {
                eprintln!("no {tool}: it does not read the .dSYM");
                continue;
            };
            let out = std::process::Command::new(path)
                .args(args)
                .arg(&file)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{tool}: {out:?}");
            assert!(out.stderr.is_empty(), "{tool}: {out:?}");
            assert!(text.contains(expected), "{tool}: {text}");
        }
    }
}

/// The tool `name` of LLVM on `PATH`, or in the newest
/// `/usr/lib/llvm-<n>/bin`, where Debian and Ubuntu install it.
fn llvm_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect());
    let mut versions: Vec<u32> = std::fs::read_dir("/usr/lib")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_prefix("llvm-")?.parse().ok()
        })
        .collect();
    versions.sort_unstable();
    dirs.extend(
        versions
            .iter()
            .rev()
            .map(|n| PathBuf::from(format!("/usr/lib/llvm-{n}/bin"))),
    );
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// A link whose `.dSYM` cannot be written fails, leaves the earlier
/// executable and `.dSYM` as they were, and nothing else in the directory
/// (D-2921).
#[test]
fn dsym_failure_changes_nothing() {
    let dir = TestDir::new("dsym-failure");
    link_program(dir.path(), "prog", DebugInfo::Full);
    let before = tree(dir.path());
    let modules = modules();
    let objects = vec![("app".to_owned(), {
        let main = record("", vec![function("main", SymbolLinkage::Export, &[], 1)]);
        object_of(&main)
    })];
    // The records of other objects than the link's: the map has none of
    // their functions.
    let records: Vec<(&str, &CodeRecord)> = modules.iter().map(|(p, r)| (*p, r)).collect();
    let archive = dir.path().join("libtest.a");
    std::fs::write(&archive, test_archive()).unwrap();
    let lld = rust_lld();
    let job = LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: &archive,
        system: &[],
        output: &dir.path().join("prog"),
        lld: &lld,
        debug: Some(DebugRecords {
            records: &records,
            level: DebugInfo::Full,
        }),
    };
    let failed = link::link_with(&job, LldLine::MachO);
    assert!(matches!(failed, Err(LinkError::Object(_))), "{failed:?}");
    std::fs::remove_file(&archive).unwrap();
    assert_eq!(tree(dir.path()), before);
}
