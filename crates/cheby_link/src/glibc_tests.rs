//! Tests `glibc_*`, `stubs_*`, `crt_*` and `lld_line_*` of links without
//! `cc` (D-2473, D-2754 to D-2758): the pinned table, the stub libraries
//! and the start object read back, the table against the host's glibc,
//! and a program linked by the toolchain's `rust-lld` alone that runs
//! its `.init_array` and reaches colocated data through
//! `R_X86_64_PLT32` (D-913).

use std::collections::BTreeSet;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
use ::object::read::elf::Dyn as _;
use ::object::read::elf::{ElfFile64, FileHeader as _, Sym as _};
use ::object::{Endianness, Object as _, ObjectSection as _, ObjectSymbol as _, SymbolIndex, elf};

use crate::glibc::{self, Arch, Library, STUB_SYMBOLS, at_floor, stub_symbol};
use crate::stubs::{StubEntry, stub_library};
use crate::{crt, link};

const ARCHES: [Arch; 2] = [Arch::X86_64, Arch::Aarch64];

/// The table is sorted by name with no name twice, so a lookup by
/// binary search finds every row; every version is glibc's at 2.28 or
/// older, or `libgcc_s`'s (D-2755).
// @decisions: D-2755
#[test]
fn glibc_table_is_sorted_and_at_glibc_2_28() {
    for pair in STUB_SYMBOLS.windows(2) {
        assert!(
            pair[0].name < pair[1].name,
            "{} before {}",
            pair[0].name,
            pair[1].name
        );
    }
    for row in STUB_SYMBOLS {
        assert_eq!(stub_symbol(row.name), Some(row));
        for arch in ARCHES {
            let Some(version) = row.version(arch) else {
                continue;
            };
            assert!(at_floor(version), "{}@{version}", row.name);
            let gcc = version.starts_with("GCC_");
            assert_eq!(gcc, row.library == Library::GccS, "{}@{version}", row.name);
        }
        // aarch64 starts at glibc 2.17.
        let aarch64 = row
            .version(Arch::Aarch64)
            .map(|v| glibc::version_numbers(v).unwrap());
        if let Some(aarch64) = aarch64.filter(|v| v.0 == "GLIBC") {
            assert!(aarch64.1 >= vec![2, 17], "{}", row.name);
        }
    }
    assert!(at_floor("GLIBC_2.28"));
    assert!(!at_floor("GLIBC_2.29"));
    assert!(!at_floor("GLIBC_2.34"));
    assert!(at_floor("GLIBC_2.3.4"));
    assert!(!at_floor("GLIBC_PRIVATE"));
}

/// What the start code imports, the stubs define, and what it defines no
/// row has; no weak name left null has a row (D-2756, D-2757).
#[test]
fn glibc_start_code_imports_are_rows() {
    for name in crt::IMPORTS {
        assert!(stub_symbol(name).is_some(), "{name}");
    }
    for name in crt::DEFINES {
        assert!(stub_symbol(name).is_none(), "{name}");
    }
    for name in glibc::UNRESOLVED_WEAK.iter().chain(glibc::LINKER_DEFINED) {
        assert!(stub_symbol(name).is_none(), "{name}");
    }
}

/// An archive's imports are its members' undefined names that no member
/// defines, strong if any reference is; the check names a strong import
/// with no row and a weak one that is not listed (D-2758).
#[test]
fn glibc_check_archive_names_what_is_missing() {
    use glibc::{Binding, ImportProblem, check_archive};
    use std::collections::BTreeMap;

    let imports: BTreeMap<String, Binding> = [
        ("memcpy", Binding::Strong),
        ("stat64", Binding::Strong),
        ("gettid", Binding::Weak),
        ("_GLOBAL_OFFSET_TABLE_", Binding::Strong),
        ("not_in_glibc", Binding::Strong),
        ("weak_not_listed", Binding::Weak),
    ]
    .into_iter()
    .map(|(name, binding)| (name.to_owned(), binding))
    .collect();
    assert_eq!(
        check_archive(&imports),
        vec![
            ImportProblem::Missing("not_in_glibc".to_owned()),
            ImportProblem::UnlistedWeak("weak_not_listed".to_owned()),
        ]
    );
}

/// A name's definitions in a stub: `(version, hidden, object size)`.
type Defined = Vec<(String, Option<String>, Option<u64>)>;

/// Reads a stub back: its soname, the versions it defines and its names.
fn read_stub(bytes: &[u8]) -> (String, BTreeSet<String>, Defined) {
    let file = ElfFile64::<Endianness>::parse(bytes).unwrap();
    let endian = file.endian();
    assert_eq!(file.elf_header().e_type(endian), elf::ET_DYN);
    let sections = file.elf_section_table();
    let table = sections.versions(endian, bytes).unwrap().unwrap();
    let symbols = sections.symbols(endian, bytes, elf::SHT_DYNSYM).unwrap();
    let mut versions = BTreeSet::new();
    let mut soname = None;
    let (mut verdefs, link) = sections.gnu_verdef(endian, bytes).unwrap().unwrap();
    let strings = sections.strings(endian, bytes, link).unwrap();
    while let Some((verdef, mut auxes)) = verdefs.next().unwrap() {
        let aux = auxes.next().unwrap().unwrap();
        let name = String::from_utf8_lossy(aux.name(endian, strings).unwrap()).into_owned();
        if verdef.vd_flags.get(endian).0 & 1 == 1 {
            assert!(soname.is_none(), "one base version");
            soname = Some(name);
        } else {
            assert!(versions.insert(name), "each version once");
        }
    }
    let mut names = Vec::new();
    for (index, symbol) in symbols.iter().enumerate().skip(1) {
        let name =
            String::from_utf8_lossy(symbols.symbol_name(endian, symbol).unwrap()).into_owned();
        let versym = table.version_index(endian, SymbolIndex(index));
        assert!(!versym.is_hidden(), "{name}");
        let version = table
            .version(versym.index())
            .unwrap()
            .map(|v| String::from_utf8_lossy(v.name()).into_owned());
        let size = (symbol.st_type() == elf::STT_OBJECT).then(|| symbol.st_size(endian));
        names.push((name, version, size));
    }
    // DT_SONAME names the library too.
    let dynamic = file.section_by_name(".dynamic").unwrap().data().unwrap();
    let dynstr = file.section_by_name(".dynstr").unwrap().data().unwrap();
    let offset = usize::try_from(u64::from_le_bytes(dynamic[8..16].try_into().unwrap())).unwrap();
    assert_eq!(
        u64::from_le_bytes(dynamic[0..8].try_into().unwrap()),
        14,
        "DT_SONAME first"
    );
    let end = dynstr[offset..].iter().position(|&b| b == 0).unwrap();
    let dt_soname = String::from_utf8_lossy(&dynstr[offset..][..end]).into_owned();
    assert_eq!(soname.as_deref(), Some(dt_soname.as_str()));
    (dt_soname, versions, names)
}

/// A stub reads back as the library it stands for: its soname, each
/// version once after the base version, and each name at its version
/// with a data object's size; the bytes depend only on the entries, not
/// their order (D-2755, D-934).
#[test]
fn stubs_read_back() {
    for arch in ARCHES {
        let entries: Vec<StubEntry> = STUB_SYMBOLS
            .iter()
            .filter(|row| row.library == Library::C)
            .filter_map(|row| {
                Some(StubEntry {
                    name: row.name.to_owned(),
                    version: Some(row.version(arch)?.to_owned()),
                    object_size: row.object_size,
                })
            })
            .chain([StubEntry {
                name: "arc4random_uniform".to_owned(),
                version: None,
                object_size: None,
            }])
            .collect();
        let bytes = stub_library(Library::C, arch, &entries);
        let mut reversed = entries.clone();
        reversed.reverse();
        assert_eq!(bytes, stub_library(Library::C, arch, &reversed));
        let file = ::object::File::parse(&*bytes).unwrap();
        let machine = match arch {
            Arch::X86_64 => ::object::Architecture::X86_64,
            Arch::Aarch64 => ::object::Architecture::Aarch64,
        };
        assert_eq!(file.architecture(), machine);
        let (soname, versions, names) = read_stub(&bytes);
        assert_eq!(soname, "libc.so.6");
        let expected: BTreeSet<String> = entries.iter().filter_map(|e| e.version.clone()).collect();
        assert_eq!(versions, expected);
        assert_eq!(names.len(), entries.len());
        let find = |name: &str| names.iter().find(|(n, _, _)| n == name).unwrap().clone();
        assert_eq!(find("arc4random_uniform").1, None);
        assert_eq!(find("environ").2, Some(8));
        assert_eq!(find("malloc").2, None);
        let memcpy = match arch {
            Arch::X86_64 => "GLIBC_2.14",
            Arch::Aarch64 => "GLIBC_2.17",
        };
        assert_eq!(find("memcpy").1.as_deref(), Some(memcpy));
        let loader = stub_library(Library::Loader, arch, &[]);
        assert_eq!(read_stub(&loader).0, Library::Loader.soname(arch));
    }
}

/// The start object defines `_start` global, `__dso_handle` and the
/// wrappers hidden and its `init` local, and imports what
/// [`crt::IMPORTS`] lists, through the relocations of each architecture
/// (D-2756).
#[test]
fn crt_object_reads_back() {
    for arch in ARCHES {
        let bytes = crt::start_object(arch, crt::Start::Stubs).unwrap();
        assert_eq!(bytes, crt::start_object(arch, crt::Start::Stubs).unwrap());
        let file = ::object::File::parse(&*bytes).unwrap();
        let mut defined = BTreeSet::new();
        let mut imported = BTreeSet::new();
        for symbol in file.symbols() {
            let name = symbol.name().unwrap();
            if symbol.is_undefined() {
                imported.insert(name.to_owned());
            } else if symbol.is_global() {
                defined.insert(name.to_owned());
                let hidden = name != "_start";
                assert_eq!(
                    matches!(symbol.flags(), ::object::SymbolFlags::Elf { st_other, .. } if st_other.0 & 3 == 2),
                    hidden,
                    "{name}"
                );
            } else if name == "cb$crt$init" {
                assert!(symbol.is_local());
            }
        }
        let start_code: BTreeSet<String> = crt::DEFINES.iter().map(|&n| n.to_owned()).collect();
        assert_eq!(defined, start_code);
        let mut imports: BTreeSet<String> = crt::IMPORTS.iter().map(|&n| n.to_owned()).collect();
        imports.extend(["main", "__init_array_start", "__init_array_end"].map(str::to_owned));
        assert_eq!(imported, imports);
        assert!(file.section_by_name(".note.GNU-stack").is_some());
        let relocations: usize = file.sections().map(|s| s.relocations().count()).sum();
        let expected = match arch {
            // _start 3, init 2, the five wrappers 5, __dso_handle 1.
            Arch::X86_64 => 11,
            // _start 5, init 4, the five wrappers 5, __dso_handle 1.
            Arch::Aarch64 => 15,
        };
        assert_eq!(relocations, expected);
    }
}

/// Every row of the table holds on the host's glibc, which is 2.28 or
/// newer: the row's library defines its version, some library defines
/// the name at it, and it is the newest of the name's versions at glibc
/// 2.28 (D-2758). On glibc 2.28 itself this says that the stubs are what
/// the system's libraries are; on the newest, that executables linked
/// against them load.
// @decisions: D-2761
#[test]
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_rows_hold_on_the_host() {
    let arch = Arch::host().unwrap();
    let problems: Vec<String> = STUB_SYMBOLS
        .iter()
        .filter_map(|row| glibc::host::check_row(row, arch).err())
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
    // A name that only a newer glibc has keeps the host's version.
    let found = glibc::host::foreign("strlen").unwrap();
    assert_eq!(found.library, Library::C);
    assert!(found.version.is_some());
}

/// One function or datum of the test program: its section, name,
/// global or not, bytes and relocations `(offset, type, target, addend)`.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
type Part = (
    &'static str,
    &'static str,
    bool,
    &'static [u8],
    &'static [(u64, elf::RelocationType, &'static str, i64)],
);

/// The test program for `arch`: `main` returns `cell`, which the
/// `.init_array` function `init` sets to 42, and `cell` is hidden data of
/// another object, which x86-64's `main` reaches through
/// `R_X86_64_PLT32`, as Cranelift's non-PIC code reaches colocated data
/// (D-913).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn test_program(arch: Arch) -> (Vec<Part>, ::object::Architecture, elf::RelocationType) {
    match arch {
        Arch::X86_64 => (
            vec![
                // lea cell@PLT(%rip), %rax; mov (%rax), %eax; ret
                (
                    ".text.main",
                    "main",
                    true,
                    &[0x48, 0x8d, 0x05, 0, 0, 0, 0, 0x8b, 0x00, 0xc3],
                    &[(3, elf::R_X86_64_PLT32, "cell", -4)],
                ),
                // movl $42, cell(%rip); ret
                (
                    ".text.init",
                    "init",
                    false,
                    &[0xc7, 0x05, 0, 0, 0, 0, 0x2a, 0, 0, 0, 0xc3],
                    &[(2, elf::R_X86_64_PC32, "cell", -8)],
                ),
            ],
            ::object::Architecture::X86_64,
            elf::R_X86_64_64,
        ),
        Arch::Aarch64 => (
            vec![
                // adrp x8, cell; ldr w0, [x8, :lo12:cell]; ret
                (
                    ".text.main",
                    "main",
                    true,
                    &[
                        0x08, 0, 0, 0x90, 0, 0x01, 0x40, 0xb9, 0xc0, 0x03, 0x5f, 0xd6,
                    ],
                    &[
                        (0, elf::R_AARCH64_ADR_PREL_PG_HI21, "cell", 0),
                        (4, elf::R_AARCH64_LDST32_ABS_LO12_NC, "cell", 0),
                    ],
                ),
                // adrp x8, cell; mov w9, #42; str w9, [x8, :lo12:cell]; ret
                (
                    ".text.init",
                    "init",
                    false,
                    &[
                        0x08, 0, 0, 0x90, 0x49, 0x05, 0x80, 0x52, 0x09, 0x01, 0, 0xb9, 0xc0, 0x03,
                        0x5f, 0xd6,
                    ],
                    &[
                        (0, elf::R_AARCH64_ADR_PREL_PG_HI21, "cell", 0),
                        (8, elf::R_AARCH64_LDST32_ABS_LO12_NC, "cell", 0),
                    ],
                ),
            ],
            ::object::Architecture::Aarch64,
            elf::R_AARCH64_ABS64,
        ),
    }
}

/// The objects of [`test_program`]: the code with its `.init_array`,
/// and `cell` alone in another object.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn test_objects(arch: Arch) -> Vec<(String, Vec<u8>)> {
    use ::object::write::{Object, Relocation, Symbol, SymbolSection};
    use ::object::{RelocationFlags, SectionKind, SymbolFlags, SymbolKind, SymbolScope};

    let (parts, architecture, abs64) = test_program(arch);
    let mut code = Object::new(
        ::object::BinaryFormat::Elf,
        architecture,
        Endianness::Little,
    );
    let cell = code.add_symbol(Symbol {
        name: b"cell".to_vec(),
        value: 0,
        size: 0,
        kind: SymbolKind::Data,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Undefined,
        flags: SymbolFlags::None,
    });
    let mut init = None;
    for (section_name, name, global, bytes, relocs) in parts {
        let section = code.add_section(
            Vec::new(),
            section_name.as_bytes().to_vec(),
            SectionKind::Text,
        );
        code.append_section_data(section, bytes, 16);
        let symbol = code.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: 0,
            size: u64::try_from(bytes.len()).unwrap(),
            kind: SymbolKind::Text,
            scope: if global {
                SymbolScope::Dynamic
            } else {
                SymbolScope::Compilation
            },
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        if name == "init" {
            init = Some(symbol);
        }
        for &(offset, r_type, _, addend) in relocs {
            code.add_relocation(
                section,
                Relocation {
                    offset,
                    symbol: cell,
                    addend,
                    flags: RelocationFlags::Elf { r_type },
                },
            )
            .unwrap();
        }
    }
    let array = code.add_section(Vec::new(), b".init_array".to_vec(), SectionKind::Data);
    code.section_mut(array).flags = ::object::SectionFlags::Elf {
        sh_type: elf::SHT_INIT_ARRAY,
        sh_flags: elf::SectionFlags(elf::SHF_ALLOC.0 | elf::SHF_WRITE.0),
    };
    code.append_section_data(array, &[0; 8], 8);
    code.add_relocation(
        array,
        Relocation {
            offset: 0,
            symbol: init.unwrap(),
            addend: 0,
            flags: RelocationFlags::Elf { r_type: abs64 },
        },
    )
    .unwrap();
    code.add_section(Vec::new(), b".note.GNU-stack".to_vec(), SectionKind::Linker);

    let mut data = Object::new(
        ::object::BinaryFormat::Elf,
        architecture,
        Endianness::Little,
    );
    let section = data.add_section(Vec::new(), b".data.cell".to_vec(), SectionKind::Data);
    data.append_section_data(section, &[0; 4], 4);
    data.add_symbol(Symbol {
        name: b"cell".to_vec(),
        value: 0,
        size: 4,
        kind: SymbolKind::Data,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(section),
        flags: SymbolFlags::None,
    });
    data.add_section(Vec::new(), b".note.GNU-stack".to_vec(), SectionKind::Linker);
    vec![
        ("prog".to_owned(), code.write().unwrap()),
        ("data".to_owned(), data.write().unwrap()),
    ]
}

/// The executable's needed libraries and the versions it needs of each.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn needs(exe: &[u8]) -> (Vec<String>, Vec<(String, String)>) {
    let file = ElfFile64::<Endianness>::parse(exe).unwrap();
    let endian = file.endian();
    let sections = file.elf_section_table();
    let mut versions = Vec::new();
    if let Some((mut verneeds, link)) = sections.gnu_verneed(endian, exe).unwrap() {
        let strings = sections.strings(endian, exe, link).unwrap();
        while let Some((verneed, mut auxes)) = verneeds.next().unwrap() {
            let library =
                String::from_utf8_lossy(verneed.file(endian, strings).unwrap()).into_owned();
            while let Some(aux) = auxes.next().unwrap() {
                versions.push((
                    library.clone(),
                    String::from_utf8_lossy(aux.name(endian, strings).unwrap()).into_owned(),
                ));
            }
        }
    }
    let mut needed = Vec::new();
    if let Some((entries, link)) = sections.dynamic(endian, exe).unwrap() {
        let strings = sections.strings(endian, exe, link).unwrap();
        for entry in entries {
            if entry.d_tag(endian) == elf::DT_NEEDED {
                let offset = u32::try_from(entry.d_val(endian)).unwrap();
                needed.push(String::from_utf8_lossy(strings.get(offset).unwrap()).into_owned());
            }
        }
    }
    (needed, versions)
}

/// `rust-lld` alone links the test program with the start object and the
/// stubs, on the line of D-2754: it runs, so `_start` called `main`
/// through `__libc_start_main` after `cb$crt$init` ran `.init_array`
/// (D-2756); it needs only glibc 2.28's versions (D-2473); and on x86-64
/// `main`'s `R_X86_64_PLT32` to the hidden `cell` of another object
/// went straight to `cell`, with no PLT entry, as GNU ld does (D-913).
// @decisions: D-2754
#[test]
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn lld_line_links_and_runs() {
    let arch = Arch::host().unwrap();
    let dir = std::env::temp_dir().join(format!("cheby-lld-line-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let archive = dir.join("libempty.a");
    std::fs::write(&archive, b"!<arch>\n").unwrap();
    let output = dir.join("prog");
    let objects = test_objects(arch);
    let lld = crate::macho_tests::rust_lld();
    let job = link::LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: &archive,
        system: &[],
        output: &output,
        lld: &lld,
        debug: None,
    };
    assert_eq!(link::LldLine::host(), Some(link::LldLine::Elf(arch)));
    link::link(&job).unwrap();
    let status = std::process::Command::new(&output).status().unwrap();
    assert_eq!(
        status.code(),
        Some(42),
        "init_array ran, and main read cell"
    );
    let exe = std::fs::read(&output).unwrap();
    let (needed, versions) = needs(&exe);
    assert_eq!(needed, ["libc.so.6"]);
    for (library, version) in &versions {
        assert_eq!(library, "libc.so.6");
        assert!(at_floor(version), "{version}");
    }
    let file = ::object::File::parse(&*exe).unwrap();
    let interp = file.section_by_name(".interp").unwrap().data().unwrap();
    assert_eq!(interp, format!("{}\0", arch.interpreter()).as_bytes());
    if arch == Arch::X86_64 {
        let symbol = |name: &str| {
            file.symbols()
                .find(|s| s.name() == Ok(name))
                .unwrap()
                .address()
        };
        let main = symbol("main");
        let text = file.section_by_name(".text").unwrap();
        let at = usize::try_from(main.checked_sub(text.address()).unwrap()).unwrap();
        let code = &text.data().unwrap()[at..][..7];
        assert_eq!(code[..3], [0x48, 0x8d, 0x05], "still a lea: {code:x?}");
        let displacement = i32::from_le_bytes(code[3..7].try_into().unwrap());
        let target = main
            .wrapping_add(7)
            .wrapping_add_signed(i64::from(displacement));
        assert_eq!(target, symbol("cell"), "PLT32 resolved to the data (D-913)");
        assert!(file.section_by_name(".plt").is_none());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// D-2754's line has D-1112's flags in `lld`'s spelling, the start object
/// first and the stubs last, each as a relative path. A link with
/// `libraries` or C code takes the system's libraries, but for Windows,
/// where the job has them (D-3181).
// @decisions: D-1112, D-1253, D-2474
#[test]
fn lld_line_is_chosen_and_spelled() {
    let objects = vec![("app".to_owned(), Vec::new())];
    let libraries = vec!["sqlite3".to_owned()];
    let job = link::LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: std::path::Path::new("/rt/libcheby_rt_exe.a"),
        system: &[],
        output: std::path::Path::new("/out/app"),
        lld: std::path::Path::new("/cache/v1/linker/0/ld.lld"),
        debug: None,
    };
    let with_libraries = link::LinkJob {
        libraries: &libraries,
        ..job
    };
    let with_c = link::LinkJob {
        c_objects: &objects,
        ..job
    };
    for line in [link::LldLine::Elf(Arch::X86_64), link::LldLine::MachO] {
        let sanitized = link::SANITIZER_RUNTIME.is_some();
        assert_eq!(link::needs_host_libs(&job, line), sanitized);
        assert!(link::needs_host_libs(&with_libraries, line));
        assert!(link::needs_host_libs(&with_c, line));
    }
    assert!(!link::needs_host_libs(&with_c, link::LldLine::Coff));
    for arch in ARCHES {
        let names = vec!["app.o".to_owned(), "cb$program.o".to_owned()];
        let stubs = link::stub_args(&["stubs/libc.so.6".to_owned()]);
        let cmd = link::lld_command(
            arch,
            &job,
            std::path::Path::new("/objects"),
            std::path::Path::new("/out/.cheby-link-1-0/app"),
            &names,
            &stubs,
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let flags = link::lld_flags(arch);
        let (flavor, rest) = args.split_at(2);
        assert_eq!(flavor, ["-flavor", "gnu"]);
        let (given, rest) = rest.split_at(flags.len());
        assert_eq!(given, flags);
        assert_eq!(
            rest,
            [
                "-o",
                "/out/.cheby-link-1-0/app",
                crt::OBJECT_NAME,
                "app.o",
                "cb$program.o",
                "/rt/libcheby_rt_exe.a",
                "--as-needed",
                "stubs/libc.so.6"
            ]
        );
        for flag in [
            "-pie",
            "--gc-sections",
            "start-stop-gc",
            "--eh-frame-hdr",
            "relro",
            "now",
            "--build-id=sha1",
        ] {
            assert!(flags.iter().any(|f| f == flag), "{flag}");
        }
        assert!(flags.iter().any(|f| f == arch.interpreter()));
    }
}

/// The list of glibc's functions (D-3185): sorted groups with no name twice,
/// the versions of a few names on both architectures, a name that one of
/// them lacks, and no name older there than its row of the stubs' table.
// @decisions: D-3185
#[test]
fn glibc_names_have_versions_for_both_architectures() {
    use glibc::names::{function, functions};
    let mut seen = BTreeSet::new();
    for (name, _) in functions() {
        assert!(seen.insert(name), "`{name}` is listed twice");
    }
    assert!(seen.len() > 3000, "{}", seen.len());
    let versions = |name: &str| {
        [Arch::X86_64, Arch::Aarch64].map(|arch| function(name, arch).map(|(_, version)| version))
    };
    let some = |x: &str, a: &str| [Some(x.to_owned()), Some(a.to_owned())];
    assert_eq!(versions("strlen"), some("GLIBC_2.2.5", "GLIBC_2.17"));
    assert_eq!(versions("arc4random"), some("GLIBC_2.36", "GLIBC_2.36"));
    assert_eq!(versions("memcpy"), some("GLIBC_2.14", "GLIBC_2.17"));
    assert_eq!(
        versions("arch_prctl"),
        [Some("GLIBC_2.2.5".to_owned()), None]
    );
    assert_eq!(versions("no_such_function"), [None, None]);
    assert_eq!(
        function("cos", Arch::Aarch64).map(|(library, _)| library),
        Some(Library::M)
    );
    for arch in [Arch::X86_64, Arch::Aarch64] {
        assert!(glibc::defines("strlen", arch));
        assert!(glibc::defines("labs", arch));
        assert!(!glibc::defines("no_such_function", arch));
        for row in STUB_SYMBOLS {
            let (Some((_, version)), Some(stub)) = (function(row.name, arch), row.version(arch))
            else {
                continue;
            };
            assert!(
                glibc::version_numbers(&version) >= glibc::version_numbers(stub),
                "{}: {version} and {stub}",
                row.name
            );
        }
    }
    assert!(!glibc::defines("arch_prctl", Arch::Aarch64));
}

/// The host's column of the list is what the host's glibc has (D-3185).
// @decisions: D-3185
#[test]
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_names_hold_on_the_host() {
    let arch = Arch::host().unwrap();
    let problems: Vec<String> = glibc::names::functions()
        .filter_map(|(name, function)| glibc::host::check_function(name, function, arch).err())
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

/// A foreign name comes at the list's version for the architecture of the
/// link, on every host, and one that nothing lists is left to `lld` in a link
/// for another architecture (D-3185).
// @decisions: D-3185
#[test]
fn glibc_foreign_symbols_do_not_depend_on_the_host() {
    for (arch, architecture, version) in [
        (Arch::X86_64, ::object::Architecture::X86_64, "GLIBC_2.2.5"),
        (Arch::Aarch64, ::object::Architecture::Aarch64, "GLIBC_2.17"),
    ] {
        let mut object = ::object::write::Object::new(
            ::object::BinaryFormat::Elf,
            architecture,
            ::object::Endianness::Little,
        );
        for name in ["labs", "strlen", "no_such_function"] {
            object.add_symbol(::object::write::Symbol {
                name: name.into(),
                value: 0,
                size: 0,
                kind: ::object::SymbolKind::Text,
                scope: ::object::SymbolScope::Dynamic,
                weak: false,
                section: ::object::write::SymbolSection::Undefined,
                flags: ::object::SymbolFlags::None,
            });
        }
        let objects = [("app".to_owned(), object.write().unwrap())];
        let found = link::foreign_symbols(arch, &objects).unwrap();
        // `strlen` is a row of the stubs' table already.
        let names: Vec<(Library, &str, Option<&str>)> = found
            .iter()
            .map(|(library, entry)| (*library, entry.name.as_str(), entry.version.as_deref()))
            .collect();
        assert_eq!(names, [(Library::C, "labs", Some(version))]);
    }
}
