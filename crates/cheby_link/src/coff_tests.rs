//! Tests of COFF objects (D-3160, `crate::coff`): what a reader finds in a
//! module's object and in the program object, and what `lld-link` makes of
//! them, with the Rust toolchain's `rust-lld` on every host.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ::object::coff::CoffHeader as _;
use ::object::read::coff::CoffFile;
use ::object::read::pe::PeFile64;
use ::object::read::{Object as _, ObjectComdat as _, ObjectSection as _, ObjectSymbol as _};
use ::object::write;
use ::object::{
    Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope, pe,
};

use cheby_codegen_clif::record::{CodeRecord, RecordReloc, RecordSymbol, SymbolLinkage};
use cheby_codegen_clif::{isa, mangle};

use crate::dwarf::DebugInfo;
use crate::linker::{Flavor, command};
use crate::macho_tests::{TestDir, rust_lld};
use crate::object::replay;
use crate::object_tests::{code_model_unit, coff_record};
use crate::pdb_tests::with_lines;
use crate::program::program_object;
use crate::program_tests::{entries, spec};
use crate::{coff, gc};

pub(crate) fn windows_isa() -> cranelift_codegen::isa::OwnedTargetIsa {
    isa::isa_for(&format!("{}-pc-windows-msvc", std::env::consts::ARCH)).unwrap()
}

pub(crate) const fn arch() -> Architecture {
    if cfg!(target_arch = "aarch64") {
        Architecture::Aarch64
    } else {
        Architecture::X86_64
    }
}

/// Every definition of a module's object is a COMDAT of its own that
/// refuses a second one, and a section's symbol comes before the name it
/// defines, or the linker takes no leader. The names are the record's,
/// whole, and a name longer than a header's 8 bytes keeps its text. Only the
/// module's own `CodeView` is in no group (D-3212).
// @decisions: D-3160, D-3212
#[test]
fn coff_each_definition_is_a_group() {
    let unit = code_model_unit();
    let record = with_lines(coff_record(&unit));
    let bytes = replay(&record, windows_isa(), &unit.path).unwrap();
    let file: CoffFile<'_> = CoffFile::parse(&*bytes).unwrap();
    assert_eq!(file.architecture(), arch());
    assert_eq!(
        file.coff_header()
            .time_date_stamp
            .get(::object::LittleEndian),
        0
    );

    let section_symbols: BTreeMap<_, _> = file
        .symbols()
        .filter(|s| s.kind() == SymbolKind::Section)
        .map(|s| (s.section_index().unwrap().0, s.index().0))
        .collect();
    let mut grouped = BTreeSet::new();
    let mut leaders = BTreeSet::new();
    for comdat in file.comdats() {
        assert_eq!(comdat.kind(), ::object::ComdatKind::NoDuplicates);
        let leader = file.symbol_by_index(comdat.symbol()).unwrap();
        assert!(section_symbols[&leader.section_index().unwrap().0] < leader.index().0);
        leaders.insert(leader.name().unwrap().to_owned());
        grouped.extend(comdat.sections().map(|section| section.0));
    }
    let defined: BTreeSet<String> = record
        .symbols
        .iter()
        .filter(|s| s.linkage != SymbolLinkage::Import)
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(leaders, defined);
    assert!(defined.iter().any(|name| name.len() > 8));
    let mut alone = Vec::new();
    for section in file.sections() {
        let name = section.name().unwrap();
        // D-2480: a Windows executable carries no DWARF.
        assert!(!name.starts_with(".debug_"));
        if !grouped.contains(&section.index().0) {
            alone.push(name);
        }
    }
    assert_eq!(alone, [".debug$S", ".debug$T"]);
    let count = |name: &str| file.sections().filter(|s| s.name() == Ok(name)).count();
    assert_eq!(count(".debug$S"), record.functions.len() + 1);
    assert_eq!(count(".pdata"), record.functions.len());
    assert_eq!(count(".xdata"), record.functions.len());
}

/// A module of more sections than a header counts gets one per kind, all
/// of which the linker keeps, and its entries stay together.
// @decisions: D-3160
#[test]
fn coff_too_many_sections_share() {
    let unit = code_model_unit();
    let record = with_lines(coff_record(&unit));
    let split = gc::split(&record, &unit.path).unwrap().unwrap();
    let write = |limit| {
        coff::module_within(
            &split.record,
            Some(&split),
            arch(),
            &unit.path,
            DebugInfo::Lines,
            limit,
        )
        .unwrap()
    };
    let apart = write(usize::MAX);
    assert_eq!(apart, replay(&record, windows_isa(), &unit.path).unwrap());
    let shared = write(8);
    let file: CoffFile<'_> = CoffFile::parse(&*shared).unwrap();
    assert_eq!(file.comdats().count(), 0);
    // A `.debug$S` starts with a signature, so each stays its own.
    let mut names: Vec<&str> = file
        .sections()
        .map(|s| s.name().unwrap())
        .filter(|name| *name != ".debug$S")
        .collect();
    let entries = file.section_by_name(gc::COFF_SECTION).unwrap();
    assert_eq!(
        entries.size(),
        40 * u64::try_from(split.chunks.len()).unwrap()
    );
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count, "{names:?}");
}

/// The entries record of a program whose `main` calls `callee`.
pub(crate) fn entries_calling(callee: &str) -> CodeRecord {
    let mut record = entries(&[]);
    record.symbols.push(RecordSymbol {
        name: callee.to_owned(),
        kind: cheby_codegen_clif::record::SymbolKind::Function,
        linkage: SymbolLinkage::Import,
    });
    let function = &mut record.functions[0];
    let (bytes, reloc) = if cfg!(target_arch = "aarch64") {
        // b callee
        (
            vec![0, 0, 0, 0x14],
            RecordReloc {
                offset: 0,
                kind: cranelift_codegen::binemit::Reloc::Arm64Call,
                symbol: 1,
                addend: 0,
            },
        )
    } else {
        // jmp callee
        (
            vec![0xe9, 0, 0, 0, 0],
            RecordReloc {
                offset: 1,
                kind: cranelift_codegen::binemit::Reloc::X86CallPCRel4,
                symbol: 1,
                addend: -4,
            },
        )
    };
    function.bytes = bytes;
    function.relocs = vec![reloc];
    record
}

/// An object that defines every name `objects` leave undefined, each as a
/// function that returns 0: the runtime of these links.
pub(crate) fn runtime(objects: &[&[u8]]) -> Vec<u8> {
    let mut defined = BTreeSet::new();
    let mut undefined = BTreeSet::new();
    for bytes in objects {
        let file: CoffFile<'_> = CoffFile::parse(*bytes).unwrap();
        for symbol in file.symbols() {
            let name = symbol.name().unwrap().to_owned();
            if symbol.is_undefined() {
                undefined.insert(name);
            } else if symbol.is_global() {
                defined.insert(name);
            }
        }
    }
    let mut object = write::Object::new(BinaryFormat::Coff, arch(), Endianness::Little);
    let text = object.section_id(write::StandardSection::Text);
    let code: &[u8] = if cfg!(target_arch = "aarch64") {
        b"\x00\x00\x80\x52\xc0\x03\x5f\xd6"
    } else {
        b"\x31\xc0\xc3"
    };
    for name in undefined.difference(&defined) {
        let at = object.append_section_data(text, code, 16);
        object.add_symbol(write::Symbol {
            name: name.as_bytes().to_vec(),
            value: at,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: write::SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
    }
    object.write().unwrap()
}

/// Links `objects` in `dir` with `lld-link`, as a program that needs no
/// library.
fn link(dir: &Path, objects: &[(&str, &[u8])]) -> Vec<u8> {
    let mut line = command(&rust_lld(), Flavor::Coff);
    line.current_dir(dir)
        .args(["/nologo", "/nodefaultlib", "/Brepro", "/WX"])
        .args(["/subsystem:console", "/entry:main", "/opt:ref,noicf"])
        .arg("/out:program.exe");
    for (name, bytes) in objects {
        std::fs::write(dir.join(name), bytes).unwrap();
        line.arg(name);
    }
    let out = line.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    std::fs::read(dir.join("program.exe")).unwrap()
}

/// The entries of the executable's `.cbfns`, without the marks around them.
fn kept(exe: &[u8]) -> Vec<[u8; 40]> {
    let file = PeFile64::parse(exe).unwrap();
    let section = file.section_by_name(".cbfns").unwrap();
    assert_eq!(section.kind(), SectionKind::ReadOnlyData);
    let size = usize::try_from(section.size()).unwrap();
    let data = &section.data().unwrap()[..size];
    assert_eq!(data[..40], [0; 40], "the mark before the entries");
    let (entries, end) = data[40..].split_at(size - 48);
    assert_eq!(end, [0; 8], "the mark after the entries");
    entries.as_chunks::<40>().0.to_vec()
}

/// Every function of the entries `found` has its unwind data in the table
/// that Windows searches, which the linker sorted (D-3210).
fn unwinds(file: &PeFile64<'_>, found: &[[u8; 40]]) {
    let base = file.relative_address_base();
    let table = file.section_by_name(".pdata").unwrap();
    let size = usize::try_from(table.size()).unwrap();
    let words: Vec<u64> = table.data().unwrap()[..size]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u64::from(u32::from_le_bytes(*word)))
        .collect();
    let width = if cfg!(target_arch = "aarch64") { 2 } else { 3 };
    let starts: Vec<u64> = words.chunks(width).map(|entry| entry[0]).collect();
    assert!(starts.is_sorted());
    for entry in found {
        let code = u64::from_le_bytes(entry[..8].try_into().unwrap()) - base;
        let len = u64::from(u32::from_le_bytes(entry[8..12].try_into().unwrap()));
        let at = starts.binary_search(&code).unwrap();
        let words = &words[at * width..][..width];
        let data = file.section_by_name(".rdata").unwrap();
        let place = usize::try_from(words[width - 1] + base - data.address()).unwrap();
        let first = &data.data().unwrap()[place..place + 4];
        if width == 3 {
            assert_eq!(words[1], code + len);
            assert_eq!(first[0], 1, "the version");
        } else {
            let header = u32::from_le_bytes(first.try_into().unwrap());
            assert_eq!(u64::from(header & 0x3_ffff) * 4, len);
        }
    }
}

/// `lld-link` takes the objects of a module and of the program: it finds
/// every name, keeps a module's functions with their entries when the
/// program reaches them, and drops both when it does not. A kept entry
/// points at the function's code, carries its record's tag, and points at
/// its call sites. Two links write the same bytes. Unwind data goes with its
/// function.
// @decisions: D-3160, D-456, D-914, D-3210
#[test]
fn coff_links_and_drops_what_nothing_reaches() {
    let unit = code_model_unit();
    let record = coff_record(&unit);
    let module = replay(&record, windows_isa(), &unit.path).unwrap();
    let split = gc::split(&record, &unit.path).unwrap().unwrap();
    let f = record
        .symbols
        .iter()
        .find(|s| s.linkage == SymbolLinkage::Hidden && s.name.starts_with("cb$fn$"))
        .unwrap();
    let records = vec![mangle::module_record(&unit.path)];
    let dir = TestDir::new("coff-link");
    let build = |entries: &CodeRecord| {
        let program = program_object(windows_isa(), &spec(&records), entries).unwrap();
        let runtime = runtime(&[&module, &program]);
        link(
            dir.path(),
            &[
                ("program.obj", program.as_slice()),
                ("app.obj", module.as_slice()),
                ("runtime.obj", runtime.as_slice()),
            ],
        )
    };

    let reached = build(&entries_calling(&f.name));
    assert_eq!(reached, build(&entries_calling(&f.name)));
    let found = kept(&reached);
    assert_eq!(found.len(), split.chunks.len());
    let file = PeFile64::parse(&*reached).unwrap();
    assert_eq!(file.architecture(), arch());
    let within = |name: &str, address: u64| {
        let section = file.section_by_name(name).unwrap();
        (section.address()..section.address() + section.size()).contains(&address)
    };
    let word = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().unwrap());
    let sites = |entry: &[u8]| usize::try_from(word(&entry[24..32])).unwrap();
    for entry in &found {
        assert!(within(".text", word(&entry[..8])));
        assert_eq!(entry[20..24], split.tag.to_le_bytes());
        if sites(entry) == 0 {
            assert_eq!(entry[32..], [0; 8]);
            continue;
        }
        // The sites are the ones of the function of that length and name.
        let chunk = split
            .chunks
            .iter()
            .find(|chunk| chunk.entry[8..20] == entry[8..20])
            .unwrap();
        assert_eq!(sites(&chunk.entry), sites(entry));
        let rdata = file.section_by_name(".rdata").unwrap();
        let at = usize::try_from(word(&entry[32..]) - rdata.address()).unwrap();
        assert_eq!(
            rdata.data().unwrap()[at..at + chunk.sites.len()],
            chunk.sites
        );
    }
    assert!(found.iter().any(|entry| sites(entry) > 0));
    unwinds(&file, &found);

    let unreached = build(&entries(&[]));
    assert_eq!(kept(&unreached), Vec::<[u8; 40]>::new());
    let text = |exe: &[u8]| {
        let file = PeFile64::parse(exe).unwrap();
        file.section_by_name(".text").unwrap().size()
    };
    assert!(text(&unreached) < text(&reached));
}

/// The machine of an object is the target's, and `main` is the one name of
/// the program object that another object may define or refer to.
// @decisions: D-3160
#[test]
fn coff_program_object_defines_main_and_the_marks() {
    let records = vec!["cb$mod$app".to_owned()];
    let bytes = program_object(windows_isa(), &spec(&records), &entries(&[0])).unwrap();
    let file: CoffFile<'_> = CoffFile::parse(&*bytes).unwrap();
    let machine = if cfg!(target_arch = "aarch64") {
        pe::IMAGE_FILE_MACHINE_ARM64
    } else {
        pe::IMAGE_FILE_MACHINE_AMD64
    };
    assert_eq!(file.coff_header().machine(), machine);
    let globals: Vec<&str> = file
        .symbols()
        .filter(|s| s.is_global() && s.is_definition())
        .map(|s| s.name().unwrap())
        .collect();
    assert_eq!(globals, ["main"]);
    for (name, section, size) in [
        (gc::COFF_START, gc::COFF_SECTION_START, 40),
        (gc::COFF_END, gc::COFF_SECTION_END, 8),
    ] {
        let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
        let found = file
            .section_by_index(symbol.section_index().unwrap())
            .unwrap();
        assert_eq!((found.name().unwrap(), found.size()), (section, size));
        assert_eq!(symbol.address(), 0);
    }
}
