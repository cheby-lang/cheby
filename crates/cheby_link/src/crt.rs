//! The start code of a Linux executable that `lld` links with no C
//! toolchain (D-2473, D-2756): what `Scrt1.o`, `crtbeginS.o` and glibc's
//! `libc_nonshared.a` give a link through `cc`, as one relocatable
//! object, [`start_object`], which goes first on the link line.
//!
//! - `_start`, the entry: it calls `__libc_start_main@GLIBC_2.2.5` (x86-64)
//!   or `@GLIBC_2.17` (aarch64) with `main`, the program object's C
//!   `main` (D-925), with `cb$crt$init` as `init` and no `fini`, as
//!   glibc's own `start.S` does for a position-independent executable.
//! - `cb$crt$init`, a local function: it calls each function of
//!   `.init_array` with `argc`, `argv` and `envp`, as glibc 2.28's
//!   `__libc_csu_init` does, which a dynamic executable takes from
//!   `libc_nonshared.a`. glibc 2.34 and later call the `init` they are
//!   given too, so it runs the array on every glibc. Rust's `std` reads
//!   the program's arguments there, and the allocator starts there.
//!   `.preinit_array` is the dynamic loader's to run, and `.fini_array`
//!   too, which it runs at exit.
//! - `__dso_handle`, hidden, holding its own address as `crtbeginS.o`'s
//!   does: `std` passes it to `__cxa_thread_atexit_impl`.
//! - The functions of `libc_nonshared.a` that Rust's `std` calls, hidden:
//!   `stat64`, `lstat64`, `fstat64` and `fstatat64`, which glibc
//!   exports only from 2.33 and which call `__xstat64` and its kin with
//!   `_STAT_VER`, 1 on x86-64 and 0 on aarch64, as glibc's wrappers do.
//! - `__isoc23_strtol`, hidden, a jump to `strtol`: C code compiled
//!   against glibc 2.38 or newer calls it, mimalloc's in a runtime archive
//!   built on such a host. It differs from `strtol` only in reading a
//!   `0b` prefix, which mimalloc's options never have.
//!
//! Every function has a section of its own, so `--gc-sections` drops the
//! ones nothing calls. The machine code is fixed bytes with their
//! relocations, assembled from the sources below with LLVM's assembler
//! (`zig cc -c`, zig 0.17.1) and checked against its output, so no
//! assembler runs at build time. Their x86-64 source:
//!
//! ```text
//!     .text
//!     .globl _start
//!     .type _start,@function
//! _start:
//!     xorl %ebp, %ebp
//!     movq %rdx, %r9
//!     popq %rsi
//!     movq %rsp, %rdx
//!     andq $-16, %rsp
//!     pushq %rax
//!     pushq %rsp
//!     xorl %r8d, %r8d
//!     leaq cb$crt$init(%rip), %rcx
//!     leaq main(%rip), %rdi
//!     callq *__libc_start_main@GOTPCREL(%rip)
//!     hlt
//!
//!     .section .text.cb$crt$init,"ax",@progbits
//! cb$crt$init:
//!     pushq %r15
//!     pushq %r14
//!     pushq %r13
//!     pushq %r12
//!     pushq %rbx
//!     movl %edi, %r13d
//!     movq %rsi, %r14
//!     movq %rdx, %r15
//!     leaq __init_array_start(%rip), %rbx
//!     leaq __init_array_end(%rip), %r12
//! 1:  cmpq %r12, %rbx
//!     jae 2f
//!     movl %r13d, %edi
//!     movq %r14, %rsi
//!     movq %r15, %rdx
//!     callq *(%rbx)
//!     addq $8, %rbx
//!     jmp 1b
//! 2:  popq %rbx
//!     popq %r12
//!     popq %r13
//!     popq %r14
//!     popq %r15
//!     retq
//!
//!     .section .text.stat64,"ax",@progbits
//!     .globl stat64
//!     .hidden stat64
//!     .type stat64,@function
//! stat64:
//!     movq %rsi, %rdx
//!     movq %rdi, %rsi
//!     movl $1, %edi
//!     jmp __xstat64@PLT
//!     .section .text.lstat64,"ax",@progbits
//!     .globl lstat64
//!     .hidden lstat64
//!     .type lstat64,@function
//! lstat64:
//!     movq %rsi, %rdx
//!     movq %rdi, %rsi
//!     movl $1, %edi
//!     jmp __lxstat64@PLT
//!     .section .text.fstat64,"ax",@progbits
//!     .globl fstat64
//!     .hidden fstat64
//!     .type fstat64,@function
//! fstat64:
//!     movq %rsi, %rdx
//!     movl %edi, %esi
//!     movl $1, %edi
//!     jmp __fxstat64@PLT
//!     .section .text.fstatat64,"ax",@progbits
//!     .globl fstatat64
//!     .hidden fstatat64
//!     .type fstatat64,@function
//! fstatat64:
//!     movl %ecx, %r8d
//!     movq %rdx, %rcx
//!     movq %rsi, %rdx
//!     movl %edi, %esi
//!     movl $1, %edi
//!     jmp __fxstatat64@PLT
//!     .section .text.isoc23,"ax",@progbits
//!     .globl __isoc23_strtol
//!     .hidden __isoc23_strtol
//!     .type __isoc23_strtol,@function
//! __isoc23_strtol:
//!     jmp strtol@PLT
//! ```
//!
//! The aarch64 source has the same shape:
//!
//! ```text
//!     .text
//!     .globl _start
//!     .type _start,%function
//! _start:
//!     mov x29, #0
//!     mov x30, #0
//!     mov x5, x0
//!     ldr x1, [sp]
//!     add x2, sp, #8
//!     mov x6, sp
//!     adrp x0, main
//!     add x0, x0, :lo12:main
//!     adrp x3, cb$crt$init
//!     add x3, x3, :lo12:cb$crt$init
//!     mov x4, #0
//!     bl __libc_start_main
//!     brk #0
//!
//!     .section .text.cb$crt$init,"ax",%progbits
//! cb$crt$init:
//!     stp x29, x30, [sp, #-64]!
//!     mov x29, sp
//!     stp x19, x20, [sp, #16]
//!     stp x21, x22, [sp, #32]
//!     stp x23, x24, [sp, #48]
//!     mov x19, x0
//!     mov x20, x1
//!     mov x21, x2
//!     adrp x22, __init_array_start
//!     add x22, x22, :lo12:__init_array_start
//!     adrp x23, __init_array_end
//!     add x23, x23, :lo12:__init_array_end
//! 1:  cmp x22, x23
//!     b.hs 2f
//!     ldr x8, [x22], #8
//!     mov x0, x19
//!     mov x1, x20
//!     mov x2, x21
//!     blr x8
//!     b 1b
//! 2:  ldp x23, x24, [sp, #48]
//!     ldp x21, x22, [sp, #32]
//!     ldp x19, x20, [sp, #16]
//!     ldp x29, x30, [sp], #64
//!     ret
//!
//!     .section .text.stat64,"ax",%progbits
//! stat64:
//!     mov x2, x1
//!     mov x1, x0
//!     mov w0, #0
//!     b __xstat64
//!     .section .text.lstat64,"ax",%progbits
//! lstat64:
//!     mov x2, x1
//!     mov x1, x0
//!     mov w0, #0
//!     b __lxstat64
//!     .section .text.fstat64,"ax",%progbits
//! fstat64:
//!     mov x2, x1
//!     mov w1, w0
//!     mov w0, #0
//!     b __fxstat64
//!     .section .text.fstatat64,"ax",%progbits
//! fstatat64:
//!     mov w4, w3
//!     mov x3, x2
//!     mov x2, x1
//!     mov w1, w0
//!     mov w0, #0
//!     b __fxstatat64
//!     .section .text.isoc23,"ax",%progbits
//! __isoc23_strtol:
//!     b strtol
//! ```

use object::write::{Object, Relocation, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags, SymbolKind,
    SymbolScope, elf,
};

use crate::LinkError;
use crate::glibc::Arch;

/// The names the start code defines for the rest of the link (module
/// documentation).
pub const DEFINES: &[&str] = &[
    "_start",
    "__dso_handle",
    "stat64",
    "lstat64",
    "fstat64",
    "fstatat64",
    "__isoc23_strtol",
];

/// The names the start code imports, which the stubs define.
pub const IMPORTS: &[&str] = &[
    "__libc_start_main",
    "__xstat64",
    "__lxstat64",
    "__fxstat64",
    "__fxstatat64",
    "strtol",
];

/// The start object's file name in the link's directory.
pub const OBJECT_NAME: &str = "cb$crt.o";

/// How far a function of the start code is seen.
#[derive(Clone, Copy)]
enum Scope {
    /// The entry, `_start`.
    Global,
    /// Seen by the link, not exported.
    Hidden,
    /// Seen only inside the start object.
    Local,
}

/// One function of the start code: its bytes, and its relocations as
/// `(offset, type, target, addend)`.
struct Function {
    name: &'static str,
    scope: Scope,
    section: &'static str,
    bytes: &'static [u8],
    relocs: &'static [(u64, elf::RelocationType, &'static str, i64)],
}

/// The x86-64 start code (module documentation).
const X86_64: &[Function] = &[
    Function {
        name: "_start",
        scope: Scope::Global,
        section: ".text",
        bytes: &[
            0x31, 0xed, 0x49, 0x89, 0xd1, 0x5e, 0x48, 0x89, 0xe2, 0x48, 0x83, 0xe4, 0xf0, 0x50,
            0x54, 0x45, 0x31, 0xc0, 0x48, 0x8d, 0x0d, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x3d,
            0x00, 0x00, 0x00, 0x00, 0xff, 0x15, 0x00, 0x00, 0x00, 0x00, 0xf4,
        ],
        relocs: &[
            (0x15, elf::R_X86_64_PC32, "cb$crt$init", -4),
            (0x1c, elf::R_X86_64_PC32, "main", -4),
            (0x22, elf::R_X86_64_GOTPCRELX, "__libc_start_main", -4),
        ],
    },
    Function {
        name: "cb$crt$init",
        scope: Scope::Local,
        section: ".text.cb$crt$init",
        bytes: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x41, 0x89, 0xfd, 0x49, 0x89,
            0xf6, 0x49, 0x89, 0xd7, 0x48, 0x8d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x4c, 0x8d, 0x25,
            0x00, 0x00, 0x00, 0x00, 0x4c, 0x39, 0xe3, 0x73, 0x11, 0x44, 0x89, 0xef, 0x4c, 0x89,
            0xf6, 0x4c, 0x89, 0xfa, 0xff, 0x13, 0x48, 0x83, 0xc3, 0x08, 0xeb, 0xea, 0x5b, 0x41,
            0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3,
        ],
        relocs: &[
            (0x15, elf::R_X86_64_PC32, "__init_array_start", -4),
            (0x1c, elf::R_X86_64_PC32, "__init_array_end", -4),
        ],
    },
    Function {
        name: "stat64",
        scope: Scope::Hidden,
        section: ".text.stat64",
        bytes: &[
            0x48, 0x89, 0xf2, 0x48, 0x89, 0xfe, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe9, 0x00, 0x00,
            0x00, 0x00,
        ],
        relocs: &[(0xc, elf::R_X86_64_PLT32, "__xstat64", -4)],
    },
    Function {
        name: "lstat64",
        scope: Scope::Hidden,
        section: ".text.lstat64",
        bytes: &[
            0x48, 0x89, 0xf2, 0x48, 0x89, 0xfe, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe9, 0x00, 0x00,
            0x00, 0x00,
        ],
        relocs: &[(0xc, elf::R_X86_64_PLT32, "__lxstat64", -4)],
    },
    Function {
        name: "fstat64",
        scope: Scope::Hidden,
        section: ".text.fstat64",
        bytes: &[
            0x48, 0x89, 0xf2, 0x89, 0xfe, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xe9, 0x00, 0x00, 0x00,
            0x00,
        ],
        relocs: &[(0xb, elf::R_X86_64_PLT32, "__fxstat64", -4)],
    },
    Function {
        name: "fstatat64",
        scope: Scope::Hidden,
        section: ".text.fstatat64",
        bytes: &[
            0x41, 0x89, 0xc8, 0x48, 0x89, 0xd1, 0x48, 0x89, 0xf2, 0x89, 0xfe, 0xbf, 0x01, 0x00,
            0x00, 0x00, 0xe9, 0x00, 0x00, 0x00, 0x00,
        ],
        relocs: &[(0x11, elf::R_X86_64_PLT32, "__fxstatat64", -4)],
    },
    Function {
        name: "__isoc23_strtol",
        scope: Scope::Hidden,
        section: ".text.__isoc23_strtol",
        bytes: &[0xe9, 0x00, 0x00, 0x00, 0x00],
        relocs: &[(0x1, elf::R_X86_64_PLT32, "strtol", -4)],
    },
];

/// The aarch64 start code (module documentation).
const AARCH64: &[Function] = &[
    Function {
        name: "_start",
        scope: Scope::Global,
        section: ".text",
        bytes: &[
            0x1d, 0x00, 0x80, 0xd2, 0x1e, 0x00, 0x80, 0xd2, 0xe5, 0x03, 0x00, 0xaa, 0xe1, 0x03,
            0x40, 0xf9, 0xe2, 0x23, 0x00, 0x91, 0xe6, 0x03, 0x00, 0x91, 0x00, 0x00, 0x00, 0x90,
            0x00, 0x00, 0x00, 0x91, 0x03, 0x00, 0x00, 0x90, 0x63, 0x00, 0x00, 0x91, 0x04, 0x00,
            0x80, 0xd2, 0x00, 0x00, 0x00, 0x94, 0x00, 0x00, 0x20, 0xd4,
        ],
        relocs: &[
            (0x18, elf::R_AARCH64_ADR_PREL_PG_HI21, "main", 0),
            (0x1c, elf::R_AARCH64_ADD_ABS_LO12_NC, "main", 0),
            (0x20, elf::R_AARCH64_ADR_PREL_PG_HI21, "cb$crt$init", 0),
            (0x24, elf::R_AARCH64_ADD_ABS_LO12_NC, "cb$crt$init", 0),
            (0x2c, elf::R_AARCH64_CALL26, "__libc_start_main", 0),
        ],
    },
    Function {
        name: "cb$crt$init",
        scope: Scope::Local,
        section: ".text.cb$crt$init",
        bytes: &[
            0xfd, 0x7b, 0xbc, 0xa9, 0xfd, 0x03, 0x00, 0x91, 0xf3, 0x53, 0x01, 0xa9, 0xf5, 0x5b,
            0x02, 0xa9, 0xf7, 0x63, 0x03, 0xa9, 0xf3, 0x03, 0x00, 0xaa, 0xf4, 0x03, 0x01, 0xaa,
            0xf5, 0x03, 0x02, 0xaa, 0x16, 0x00, 0x00, 0x90, 0xd6, 0x02, 0x00, 0x91, 0x17, 0x00,
            0x00, 0x90, 0xf7, 0x02, 0x00, 0x91, 0xdf, 0x02, 0x17, 0xeb, 0xe2, 0x00, 0x00, 0x54,
            0xc8, 0x86, 0x40, 0xf8, 0xe0, 0x03, 0x13, 0xaa, 0xe1, 0x03, 0x14, 0xaa, 0xe2, 0x03,
            0x15, 0xaa, 0x00, 0x01, 0x3f, 0xd6, 0xf9, 0xff, 0xff, 0x17, 0xf7, 0x63, 0x43, 0xa9,
            0xf5, 0x5b, 0x42, 0xa9, 0xf3, 0x53, 0x41, 0xa9, 0xfd, 0x7b, 0xc4, 0xa8, 0xc0, 0x03,
            0x5f, 0xd6,
        ],
        relocs: &[
            (
                0x20,
                elf::R_AARCH64_ADR_PREL_PG_HI21,
                "__init_array_start",
                0,
            ),
            (
                0x24,
                elf::R_AARCH64_ADD_ABS_LO12_NC,
                "__init_array_start",
                0,
            ),
            (0x28, elf::R_AARCH64_ADR_PREL_PG_HI21, "__init_array_end", 0),
            (0x2c, elf::R_AARCH64_ADD_ABS_LO12_NC, "__init_array_end", 0),
        ],
    },
    Function {
        name: "stat64",
        scope: Scope::Hidden,
        section: ".text.stat64",
        bytes: &[
            0xe2, 0x03, 0x01, 0xaa, 0xe1, 0x03, 0x00, 0xaa, 0x00, 0x00, 0x80, 0x52, 0x00, 0x00,
            0x00, 0x14,
        ],
        relocs: &[(0xc, elf::R_AARCH64_JUMP26, "__xstat64", 0)],
    },
    Function {
        name: "lstat64",
        scope: Scope::Hidden,
        section: ".text.lstat64",
        bytes: &[
            0xe2, 0x03, 0x01, 0xaa, 0xe1, 0x03, 0x00, 0xaa, 0x00, 0x00, 0x80, 0x52, 0x00, 0x00,
            0x00, 0x14,
        ],
        relocs: &[(0xc, elf::R_AARCH64_JUMP26, "__lxstat64", 0)],
    },
    Function {
        name: "fstat64",
        scope: Scope::Hidden,
        section: ".text.fstat64",
        bytes: &[
            0xe2, 0x03, 0x01, 0xaa, 0xe1, 0x03, 0x00, 0x2a, 0x00, 0x00, 0x80, 0x52, 0x00, 0x00,
            0x00, 0x14,
        ],
        relocs: &[(0xc, elf::R_AARCH64_JUMP26, "__fxstat64", 0)],
    },
    Function {
        name: "fstatat64",
        scope: Scope::Hidden,
        section: ".text.fstatat64",
        bytes: &[
            0xe4, 0x03, 0x03, 0x2a, 0xe3, 0x03, 0x02, 0xaa, 0xe2, 0x03, 0x01, 0xaa, 0xe1, 0x03,
            0x00, 0x2a, 0x00, 0x00, 0x80, 0x52, 0x00, 0x00, 0x00, 0x14,
        ],
        relocs: &[(0x14, elf::R_AARCH64_JUMP26, "__fxstatat64", 0)],
    },
    Function {
        name: "__isoc23_strtol",
        scope: Scope::Hidden,
        section: ".text.__isoc23_strtol",
        bytes: &[0x00, 0x00, 0x00, 0x14],
        relocs: &[(0, elf::R_AARCH64_JUMP26, "strtol", 0)],
    },
];

/// What a start object is for: how much of the module's code it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// An executable that links stubs: all of it.
    Stubs,
    /// An executable that links the system's own libraries, for its C code
    /// (D-3181): `_start`, `cb$crt$init` and `__dso_handle`. The rest would
    /// stand before the system's functions, which C code may call for what
    /// they do on this system, such as `__isoc23_strtol`.
    HostLibs,
    /// A shared library with C code (D-3182): `__dso_handle`, which
    /// `atexit` of `libc_nonshared.a` names.
    Shared,
}

/// The start object for `arch` and `start` (module documentation). Its bytes
/// depend only on them.
///
/// # Errors
///
/// [`LinkError::Object`] if the `object` crate refuses the object.
pub fn start_object(arch: Arch, start: Start) -> Result<Vec<u8>, LinkError> {
    let (architecture, functions, abs64) = match arch {
        Arch::X86_64 => (Architecture::X86_64, X86_64, elf::R_X86_64_64),
        Arch::Aarch64 => (Architecture::Aarch64, AARCH64, elf::R_AARCH64_ABS64),
    };
    let functions: Vec<&Function> = functions
        .iter()
        .filter(|function| match start {
            Start::Stubs => true,
            Start::HostLibs => matches!(function.name, "_start" | "cb$crt$init"),
            Start::Shared => false,
        })
        .collect();
    let mut object = Object::new(BinaryFormat::Elf, architecture, Endianness::Little);
    object.add_file_symbol(OBJECT_NAME.as_bytes().to_vec());
    let mut sections = Vec::with_capacity(functions.len());
    for function in &functions {
        let section = object.add_section(
            Vec::new(),
            function.section.as_bytes().to_vec(),
            SectionKind::Text,
        );
        object.append_section_data(section, function.bytes, 16);
        let (scope, kind) = match function.scope {
            Scope::Global => (SymbolScope::Dynamic, SymbolKind::Text),
            Scope::Hidden => (SymbolScope::Linkage, SymbolKind::Text),
            Scope::Local => (SymbolScope::Compilation, SymbolKind::Text),
        };
        object.add_symbol(Symbol {
            name: function.name.as_bytes().to_vec(),
            value: 0,
            size: u64::try_from(function.bytes.len()).unwrap_or(u64::MAX),
            kind,
            scope,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        sections.push(section);
    }
    // `__dso_handle` holds its own address.
    let data = object.add_section(
        Vec::new(),
        b".data.rel.ro.__dso_handle".to_vec(),
        SectionKind::ReadOnlyDataWithRel,
    );
    object.append_section_data(data, &[0; 8], 8);
    let dso_handle = object.add_symbol(Symbol {
        name: b"__dso_handle".to_vec(),
        value: 0,
        size: 8,
        kind: SymbolKind::Data,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(data),
        flags: SymbolFlags::None,
    });
    let reloc = |object: &mut Object<'_>, section, offset, r_type, symbol, addend| {
        object
            .add_relocation(
                section,
                Relocation {
                    offset,
                    symbol,
                    addend,
                    flags: RelocationFlags::Elf { r_type },
                },
            )
            .map_err(|e| LinkError::Object(e.to_string()))
    };
    reloc(&mut object, data, 0, abs64, dso_handle, 0)?;
    for (function, &section) in functions.iter().zip(&sections) {
        for &(offset, r_type, target, addend) in function.relocs {
            let symbol = match object.symbol_id(target.as_bytes()) {
                Some(symbol) => symbol,
                None => object.add_symbol(Symbol {
                    name: target.as_bytes().to_vec(),
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Unknown,
                    scope: SymbolScope::Dynamic,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                }),
            };
            reloc(&mut object, section, offset, r_type, symbol, addend)?;
        }
    }
    // A non-executable stack, as every object of the link asks.
    object.add_section(Vec::new(), b".note.GNU-stack".to_vec(), SectionKind::Linker);
    object.write().map_err(|e| LinkError::Object(e.to_string()))
}
