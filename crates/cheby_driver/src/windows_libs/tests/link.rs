//! A link of a small program for each Windows platform against a fetched
//! set, with the toolchain's `rust-lld` as `lld-link`. The set is made up:
//! import libraries that name a few system functions, and a C runtime that
//! is one start function. A Windows machine has to run what comes out.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use cheby_link::linker::{Flavor, command};
use object::read::pe::{ImageNtHeaders as _, PeFile64};
use object::write::{Object, Relocation, StandardSection, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, Object as _, RelocationFlags, SymbolFlags, SymbolKind,
    SymbolScope, pe,
};

use super::*;
use crate::linker_tests::rust_lld;

/// An object that defines the function `name` as `code`, with relocations
/// at an offset, of a COFF type, to an undefined name.
fn function(
    arch: Arch,
    name: &str,
    code: &[u8],
    relocations: &[(u64, pe::RelocationType, &str)],
) -> Vec<u8> {
    let architecture = match arch {
        Arch::X86_64 => Architecture::X86_64,
        Arch::Aarch64 => Architecture::Aarch64,
    };
    let mut object = Object::new(BinaryFormat::Coff, architecture, Endianness::Little);
    let text = object.section_id(StandardSection::Text);
    let at = object.append_section_data(text, code, 16);
    let symbol = |name: &str, value, section| Symbol {
        name: name.as_bytes().to_vec(),
        value,
        size: 0,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section,
        flags: SymbolFlags::None,
    };
    object.add_symbol(symbol(name, at, SymbolSection::Section(text)));
    for &(offset, typ, to) in relocations {
        let symbol = object.add_symbol(symbol(to, 0, SymbolSection::Undefined));
        object
            .add_relocation(
                text,
                Relocation {
                    offset: at + offset,
                    symbol,
                    addend: 0,
                    flags: RelocationFlags::Coff { typ },
                },
            )
            .unwrap();
    }
    object.write().unwrap()
}

/// `mainCRTStartup`: calls `main`, then `ExitProcess` with its result.
fn start(arch: Arch) -> Vec<u8> {
    match arch {
        // sub rsp, 40; call main; mov ecx, eax; call [rip + ExitProcess]; int3
        Arch::X86_64 => function(
            arch,
            "mainCRTStartup",
            b"\x48\x83\xec\x28\xe8\0\0\0\0\x89\xc1\xff\x15\0\0\0\0\xcc",
            &[
                (5, pe::IMAGE_REL_AMD64_REL32, "main"),
                (13, pe::IMAGE_REL_AMD64_REL32, "__imp_ExitProcess"),
            ],
        ),
        // stp x29, x30, [sp, -16]!; bl main; adrp x8, ExitProcess;
        // ldr x8, [x8, ExitProcess]; blr x8; brk 0
        Arch::Aarch64 => {
            let code: Vec<u8> = [
                0xa9bf_7bfd_u32,
                0x9400_0000,
                0x9000_0008,
                0xf940_0108,
                0xd63f_0100,
                0xd420_0000,
            ]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
            function(
                arch,
                "mainCRTStartup",
                &code,
                &[
                    (4, pe::IMAGE_REL_ARM64_BRANCH26, "main"),
                    (8, pe::IMAGE_REL_ARM64_PAGEBASE_REL21, "__imp_ExitProcess"),
                    (12, pe::IMAGE_REL_ARM64_PAGEOFFSET_12L, "__imp_ExitProcess"),
                ],
            )
        }
    }
}

/// `main`, which returns 7.
fn main_object(arch: Arch) -> Vec<u8> {
    let code: &[u8] = match arch {
        // mov eax, 7; ret
        Arch::X86_64 => b"\xb8\x07\0\0\0\xc3",
        // mov w0, 7; ret
        Arch::Aarch64 => b"\xe0\x00\x80\x52\xc0\x03\x5f\xd6",
    };
    function(arch, "main", code, &[])
}

/// The member of an import library for the function `name` of `dll`: the
/// short form of the PE format's specification.
fn import(arch: Arch, name: &str, dll: &str) -> Vec<u8> {
    let machine = match arch {
        Arch::X86_64 => pe::IMAGE_FILE_MACHINE_AMD64,
        Arch::Aarch64 => pe::IMAGE_FILE_MACHINE_ARM64,
    };
    let names = format!("{name}\0{dll}\0");
    let mut out = vec![0, 0, 0xff, 0xff, 0, 0];
    out.extend(machine.0.to_le_bytes());
    out.extend([0; 4]);
    out.extend(u32::try_from(names.len()).unwrap().to_le_bytes());
    out.extend([0, 0]);
    // A function, by its name as it is.
    out.extend((1_u16 << 2).to_le_bytes());
    out.extend(names.as_bytes());
    out
}

/// A library of `members`, each with the names it defines.
fn library(members: &[(Vec<&str>, Vec<u8>)]) -> Vec<u8> {
    let header =
        |name: &str, len: usize| format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{len:<10}`\n", 0, 0, 0, 0);
    let names: Vec<u8> = members
        .iter()
        .flat_map(|(names, _)| names)
        .flat_map(|name| [name.as_bytes(), b"\0"].concat())
        .collect();
    let count: usize = members.iter().map(|(names, _)| names.len()).sum();
    let even = |len: usize| len + len % 2;
    let index_len = 4 + 4 * count + names.len();
    let mut offsets = Vec::new();
    let mut bodies = Vec::new();
    for (n, (defined, bytes)) in members.iter().enumerate() {
        let at = u32::try_from(8 + 60 + even(index_len) + bodies.len()).unwrap();
        offsets.extend(defined.iter().flat_map(|_| at.to_be_bytes()));
        bodies.extend(header(&format!("m{n}.obj/"), bytes.len()).into_bytes());
        bodies.extend(bytes);
        bodies.resize(even(bodies.len()), b'\n');
    }
    let mut out = b"!<arch>\n".to_vec();
    out.extend(header("/", index_len).into_bytes());
    out.extend(u32::try_from(count).unwrap().to_be_bytes());
    out.extend(offsets);
    out.extend(names);
    out.resize(8 + 60 + even(index_len), 0);
    out.extend(bodies);
    out
}

/// The made-up library `name`.
fn made_up(arch: Arch, name: &str) -> Vec<u8> {
    let imports = |dll: &str, functions: &[&str]| {
        let members: Vec<(String, Vec<u8>)> = functions
            .iter()
            .map(|function| (format!("__imp_{function}"), import(arch, function, dll)))
            .collect();
        let members: Vec<(Vec<&str>, Vec<u8>)> = members
            .iter()
            .zip(functions)
            .map(|((imp, bytes), &function)| (vec![imp.as_str(), function], bytes.clone()))
            .collect();
        library(&members)
    };
    match name {
        "libcmt.lib" => library(&[(vec!["mainCRTStartup"], start(arch))]),
        "kernel32.lib" => imports("KERNEL32.dll", &["ExitProcess", "GetStdHandle"]),
        "ntdll.lib" => imports("ntdll.dll", &["NtCreateNamedPipeFile"]),
        "advapi32.lib" => imports("ADVAPI32.dll", &["OpenProcessToken"]),
        "userenv.lib" => imports("USERENV.dll", &["GetUserProfileDirectoryW"]),
        _ => library(&[(
            vec!["cheby_made_up"],
            function(arch, "cheby_made_up", b"\0\0\0\0", &[]),
        )]),
    }
}

/// Two machines that fetch the set, here two caches, link the same bytes,
/// for each platform, from directories with other names.
// @decisions: D-2479, D-3134
#[test]
fn windows_link_is_the_same_from_every_cache() {
    let (list, bodies) = packages(made_up);
    let server = Server::new(bodies);
    let list = list(&server.url);
    let lld = rust_lld();
    for (arch, machine) in [
        (Arch::X86_64, pe::IMAGE_FILE_MACHINE_AMD64),
        (Arch::Aarch64, pe::IMAGE_FILE_MACHINE_ARM64),
    ] {
        let link = |cache: &str| {
            let root = TestDir::new(&format!("{cache}-{}", arch.platform()));
            let libs = locate(Request {
                arch,
                ..request(&list, &root.0.join("windows"), Some(ACCEPT))
            })
            .unwrap();
            fs::write(root.0.join("main.obj"), main_object(arch)).unwrap();
            let out = command(&lld, Flavor::Coff)
                .current_dir(&root.0)
                .args(["/nologo", "/nodefaultlib", "/Brepro", "/subsystem:console"])
                .args(["/entry:mainCRTStartup", "/out:main.exe", "main.obj"])
                .args(libs.files())
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            fs::read(root.0.join("main.exe")).unwrap()
        };
        let exe = link("here");
        assert_eq!(exe, link("another-machine"), "{}", arch.platform());

        let file = PeFile64::parse(exe.as_slice()).unwrap();
        let header = file.nt_headers().file_header();
        assert_eq!(header.machine.get(object::LittleEndian), machine);
        let imports: Vec<(String, String)> = file
            .imports()
            .unwrap()
            .map(|import| {
                let import = import.unwrap();
                let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
                (text(import.library()), text(import.name().name().unwrap()))
            })
            .collect();
        assert_eq!(
            imports,
            [("KERNEL32.dll".to_owned(), "ExitProcess".to_owned())]
        );
    }
}
