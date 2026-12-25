//! Tests of the `CodeView` records (D-2480, D-3212): the exact bytes of a
//! small module and of its variables, a name past a record's size, lines and
//! places past the short forms, and the registers' numbers. `pdb_tests.rs` reads whole PDBs.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]

use ::object::Architecture;

use cheby_codegen_clif::SourceRow;
use cheby_codegen_clif::record::{FunctionDebug, RecordDebug, VarLoc};
use pdb2::register::{AMD64Register, ARM64Register};

use crate::codeview::{MAX_NAME, Memory, Place, module, register};
use crate::dwarf::DebugInfo;
use crate::dwarf_full_tests::constants_record;
use crate::pdb_tests::record;

/// The records of a `.debug$T` or of a subsection of symbols: the kind and
/// what follows it, each a multiple of four bytes long.
fn records(mut bytes: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let len = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
        assert!((len + 2).is_multiple_of(4));
        out.push((u16::from_le_bytes([bytes[2], bytes[3]]), &bytes[4..len + 2]));
        bytes = &bytes[len + 2..];
    }
    out
}

/// The subsections of a `.debug$S`: the kind and the contents.
fn subsections(bytes: &[u8]) -> Vec<(u32, &[u8])> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(word(0), 4);
    let mut out = Vec::new();
    let mut at = 4;
    while at < bytes.len() {
        let len = usize::try_from(word(at + 4)).unwrap();
        out.push((word(at), &bytes[at + 8..at + 8 + len]));
        at = (at + 8 + len).next_multiple_of(4);
    }
    out
}

/// The module's own section, its types, and a function's section with the
/// places in it.
// @decisions: D-2480, D-3212
#[test]
fn codeview_bytes() {
    let record = record();
    for (arch, machine) in [
        (Architecture::X86_64, 0xd0_u16),
        (Architecture::Aarch64, 0xf6),
    ] {
        let view = module(&record, "app", DebugInfo::Lines, arch)
            .unwrap()
            .unwrap();
        let parts = subsections(&view.module);
        let kinds: Vec<u32> = parts.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [0xf1, 0xf4, 0xf3]);
        let symbols = records(parts[0].1);
        assert_eq!(symbols[0], (0x1101, &b"\0\0\0\0app\0"[..]));
        assert_eq!(symbols[1].0, 0x113c);
        assert_eq!(symbols[1].1[4..6], machine.to_le_bytes());
        assert!(symbols[1].1[22..].starts_with(b"cheby "));
        assert_eq!(parts[1].1, [1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parts[2].1, b"\0src/main.cheby\0");
        assert_eq!(view.types[..4], [4, 0, 0, 0]);
        assert_eq!(
            records(&view.types[4..]),
            [
                (0x1201, &[0; 4][..]),
                (0x1008, &[3, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0]),
            ]
        );
    }
    let view = module(&record, "app", DebugInfo::Lines, Architecture::X86_64);
    let view = view.unwrap().unwrap();
    let f = view.functions[0].as_ref().unwrap();
    let parts = subsections(&f.bytes);
    assert_eq!(parts.len(), 2);
    let symbols = records(parts[0].1);
    let (kind, procedure) = symbols[0];
    assert_eq!(kind, 0x1110);
    assert_eq!(procedure[12..16], 64_u32.to_le_bytes());
    assert_eq!(procedure[24..28], 0x1001_u32.to_le_bytes());
    assert!(procedure[35..].starts_with(b"cb$fn$app$f\0"));
    assert_eq!(symbols[1..], [(6, &[][..])]);
    // The file, two lines, and the length of both with their header.
    let (kind, lines) = parts[1];
    assert_eq!(kind, 0xf2);
    let words: Vec<u32> = lines[8..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect();
    assert_eq!(words, [64, 0, 2, 28, 0, 1 << 31 | 3, 8, 1 << 31 | 4]);
    // Both places are the function's start, in the bytes left as zeros.
    let place = |at| Place { at, offset: 0 };
    assert_eq!(f.places, [place(4 + 8 + 4 + 28), place(4 + 8 + 56 + 8)]);
    for place in &f.places {
        let at = usize::try_from(place.at).unwrap();
        assert_eq!(f.bytes[at..at + 6], [0; 6]);
    }
}

/// D-3260: a line that comes back, as in the rare code behind the function's
/// end, has an entry there too, which a stack trace reads.
// @decisions: D-3260
#[test]
fn codeview_lines_that_come_back() {
    let mut record = record();
    record.functions[0].positions = [(0, 3), (8, 4), (32, 5), (40, 4), (48, 3)]
        .map(|(offset, line)| SourceRow {
            offset,
            line,
            column: 1,
        })
        .to_vec();
    for level in [DebugInfo::Lines, DebugInfo::Full] {
        let view = module(&record, "app", level, Architecture::X86_64);
        let view = view.unwrap().unwrap();
        let parts = subsections(&view.functions[0].as_ref().unwrap().bytes);
        let entries: Vec<(u32, u32)> = parts[1].1[24..]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&[a, b, c, d, e, f, g, h]| {
                let line = u32::from_le_bytes([e, f, g, h]);
                (u32::from_le_bytes([a, b, c, d]), line & !(1 << 31))
            })
            .collect();
        assert_eq!(entries, [(0, 3), (8, 4), (32, 5), (40, 4), (48, 3)]);
    }
}

/// D-3227: a variable that is a constant is a static of its function, which
/// names memory with the value, and one that is so in a part of the code
/// keeps its register.
// @decisions: D-3227
#[test]
fn codeview_constants_are_statics() {
    let record = constants_record();
    let view = module(&record, "app", DebugInfo::Full, Architecture::X86_64);
    let view = view.unwrap().unwrap();
    let f = view.functions[0].as_ref().unwrap();
    let memory: Vec<Memory> = f.constants.iter().map(|c| c.memory).collect();
    assert_eq!(
        memory,
        [
            Memory::Value(7),
            Memory::Value(u64::MAX),
            Memory::Value(0.5_f64.to_bits()),
            Memory::Value(1),
            Memory::AddressOf(2),
            Memory::Word(3),
        ]
    );
    for constant in &f.constants {
        let at = usize::try_from(constant.at).unwrap();
        assert_eq!(f.bytes[at..at + 6], [0; 6]);
    }
    let parts = subsections(&f.bytes);
    let symbols = records(parts[0].1);
    let statics: Vec<&[u8]> = symbols
        .iter()
        .filter(|(kind, _)| *kind == 0x110c)
        .map(|(_, bytes)| *bytes)
        .collect();
    assert_eq!(statics.len(), 6);
    assert!(statics[4][10..].starts_with(b"text\0"));
    let locals: Vec<&[u8]> = symbols
        .iter()
        .filter(|(kind, _)| *kind == 0x113e)
        .map(|(_, bytes)| *bytes)
        .collect();
    assert_eq!(locals.len(), 1);
    assert!(locals[0][6..].starts_with(b"mixed\0"));
}

/// A record without a source or without rows has nothing to say.
// @decisions: D-3212
#[test]
fn codeview_needs_lines() {
    let view = |record| module(&record, "app", DebugInfo::Full, Architecture::X86_64).unwrap();
    let mut none = record();
    none.source = None;
    assert_eq!(view(none), None);
    let mut none = record();
    for function in &mut none.functions {
        function.positions.clear();
    }
    assert_eq!(view(none), None);
}

/// A name past what a record holds is cut, at a character's boundary.
// @decisions: D-3212
#[test]
fn codeview_cuts_long_names() {
    let mut record = record();
    record.symbols[0].name = "é".repeat(MAX_NAME);
    let view = module(&record, "app", DebugInfo::Lines, Architecture::X86_64);
    let view = view.unwrap().unwrap();
    let f = view.functions[0].as_ref().unwrap();
    let parts = subsections(&f.bytes);
    let name = &records(parts[0].1)[0].1[35..];
    let end = name.iter().position(|&byte| byte == 0).unwrap();
    assert_eq!(end, MAX_NAME);
    assert_eq!(
        std::str::from_utf8(&name[..end]).unwrap(),
        "é".repeat(MAX_NAME / 2)
    );
}

/// The annotations of an inline site, with a line and a place past the one
/// byte that holds both, and a line that goes back.
// @decisions: D-3212
#[test]
fn codeview_annotations() {
    let mut record = record();
    record.functions[0].bytes = vec![0; 0x9000];
    let row = |offset, line| SourceRow {
        offset,
        line,
        column: 1,
    };
    record.functions[0].positions = vec![row(0, 3), row(4, 100), row(8, 101), row(0x5000, 90)];
    let mut debug: Vec<FunctionDebug> = record.function_debug().unwrap();
    debug[0].scopes.truncate(1);
    debug[0].scope_rows = vec![(4, 1), (0x8000, 0)];
    debug[0].vars.clear();
    record.debug = RecordDebug::of(&debug);
    let view = module(&record, "app", DebugInfo::Full, Architecture::X86_64);
    let view = view.unwrap().unwrap();
    let f = view.functions[0].as_ref().unwrap();
    let parts = subsections(&f.bytes);
    let symbols = records(parts[0].1);
    let (kind, site) = symbols[1];
    assert_eq!(kind, 0x114d);
    assert_eq!(site[8..12], 0x1002_u32.to_le_bytes());
    assert_eq!(
        site[12..],
        [
            // 4 bytes on and 10 lines on, from the lowest line, 90.
            6, 20, 3, 4, //
            // Both in one: 1 line and 4 bytes on.
            11, 0x24, //
            // 11 lines back, and 0x4ff8 bytes on in four bytes.
            6, 23, 3, 0xc0, 0, 0x4f, 0xf8, //
            // The code ends 0x3000 bytes on, in two bytes.
            4, 0xb0, 0, //
        ]
    );
    assert_eq!(symbols[2].0, 0x114e);
    // The inlinee: its name's number, the file and the line to count from.
    let inlinees = subsections(&view.module)[3];
    assert_eq!(inlinees.0, 0xf6);
    assert_eq!(inlinees.1[4..], [2, 0x10, 0, 0, 0, 0, 0, 0, 90, 0, 0, 0]);
}

/// The symbols of a function's variables, with the built-in types and the
/// structure that they name.
// @decisions: D-2480, D-3215
#[test]
fn codeview_variables() {
    let mut record = record();
    let mut debug = record.function_debug().unwrap();
    // A range past what one symbol covers.
    record.functions[0].bytes = vec![0; 0x2_0000];
    debug[0].vars[3].ranges[0].start = 0x40;
    debug[0].vars[3].ranges[0].end = 0x1_0040;
    record.debug = RecordDebug::of(&debug);
    for (arch, frame, float, long) in [
        (Architecture::X86_64, 334_u16, 154_u16, 329_u16),
        (Architecture::Aarch64, 79, 67, 53),
    ] {
        let view = module(&record, "app", DebugInfo::Full, arch);
        let view = view.unwrap().unwrap();
        let f = view.functions[0].as_ref().unwrap();
        let parts = subsections(&f.bytes);
        let symbols = records(parts[0].1);
        let kinds: Vec<u16> = symbols.iter().map(|(kind, _)| *kind).collect();
        let locals = kinds.iter().filter(|kind| **kind == 0x113e).count();
        assert_eq!(locals, debug[0].vars.len());
        let last = kinds.iter().rposition(|kind| *kind == 0x1141).unwrap();
        let first = kinds.iter().position(|kind| *kind == 0x114d).unwrap();
        assert!(
            last < first,
            "the variables are the function's, not a site's"
        );
        let of = |name: &str| {
            let at = symbols
                .iter()
                .position(|(kind, bytes)| {
                    *kind == 0x113e && bytes[6..].starts_with(format!("{name}\0").as_bytes())
                })
                .unwrap();
            let ranges: Vec<(u16, &[u8])> = symbols[at + 1..]
                .iter()
                .take_while(|(kind, _)| [0x1141, 0x1145].contains(kind))
                .copied()
                .collect();
            let ty = u32::from_le_bytes(symbols[at].1[..4].try_into().unwrap());
            let flags = u16::from_le_bytes([symbols[at].1[4], symbols[at].1[5]]);
            (ty, flags, ranges)
        };
        let [one, two, three, four] = &*debug[0].vars else {
            panic!("the record has four variables");
        };
        // A parameter in a register, then in the frame, 16 bytes above what
        // the record says.
        let (ty, flags, ranges) = of(&one.name);
        assert_eq!((ty, flags), (0x13, 1));
        let VarLoc::Frame(offset) = one.ranges[1].loc else {
            panic!("not in the frame");
        };
        let offset = i32::try_from(offset).unwrap() + 16;
        let bytes = [&frame.to_le_bytes()[..], &[0; 2], &offset.to_le_bytes()].concat();
        let kinds: Vec<u16> = ranges.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [0x1141, 0x1145]);
        assert!(ranges[1].1.starts_with(&bytes));
        // One in a register.
        let (ty, flags, ranges) = of(&two.name);
        assert_eq!((ty, flags), (0x41, 1));
        let bytes = [&float.to_le_bytes()[..], &[0; 8], &[6, 0]].concat();
        assert_eq!(ranges, [(0x1141, &*bytes)]);
        // One of a structure, which lives nowhere.
        assert_eq!(of(&three.name), (0x1005, 1 << 8, Vec::new()));
        // One whose range is cut in two.
        let (ty, flags, ranges) = of(&four.name);
        assert_eq!((ty, flags), (0x13, 0));
        let bytes = |len: u16| [&long.to_le_bytes()[..], &[0; 8], &len.to_le_bytes()].concat();
        assert_eq!(
            ranges,
            [(0x1141, &*bytes(0xf000)), (0x1141, &*bytes(0x1000))]
        );
        let offsets: Vec<u32> = f.places.iter().map(|place| place.offset).collect();
        assert!(offsets.ends_with(&[0x40, 0xf040, 0]), "{offsets:x?}");
        // The structure, after its base and the base's one member (D-3217).
        let types = records(&view.types[4..]);
        assert_eq!(
            types[2..6],
            [
                (0x1203, &b"\x0d\x15\x03\0\x23\0\0\0\0\0word\0\xf1"[..]),
                (
                    0x1505,
                    &b"\x01\0\0\0\x02\x10\0\0\0\0\0\0\0\0\0\0\x08\0cheby_value\0\xf2\xf1"[..]
                ),
                (0x1203, &b"\0\x14\x03\0\x03\x10\0\0\0\0\xf2\xf1"[..]),
                (
                    0x1505,
                    &b"\x01\0\0\0\x04\x10\0\0\0\0\0\0\0\0\0\0\x08\0List<Int>\0"[..]
                ),
            ]
        );
    }
}

/// The registers' numbers, against the names that `pdb2` gives them.
// @decisions: D-3215
#[test]
fn codeview_registers() {
    const LEGACY: [(&str, [&str; 4]); 8] = [
        ("rax", ["AL", "AX", "EAX", "RAX"]),
        ("rdx", ["DL", "DX", "EDX", "RDX"]),
        ("rcx", ["CL", "CX", "ECX", "RCX"]),
        ("rbx", ["BL", "BX", "EBX", "RBX"]),
        ("rsi", ["SIL", "SI", "ESI", "RSI"]),
        ("rdi", ["DIL", "DI", "EDI", "RDI"]),
        ("rbp", ["BPL", "BP", "EBP", "RBP"]),
        ("rsp", ["SPL", "SP", "ESP", "RSP"]),
    ];
    let name = |arch, reg, size| {
        let number = register(arch, reg, size)?;
        Some(if arch == Architecture::Aarch64 {
            ARM64Register::try_from(number).unwrap().to_string()
        } else {
            AMD64Register::try_from(number).unwrap().to_string()
        })
    };
    let x64 = |reg, size| name(Architecture::X86_64, reg, size);
    for (class, size) in [1, 2, 4, 8].into_iter().enumerate() {
        for (reg, (dwarf, names)) in (0..).zip(LEGACY) {
            assert_eq!(x64(reg, size).as_deref(), Some(names[class]), "{dwarf}");
        }
        for reg in 8..16 {
            let suffix = ["B", "W", "D", ""][class];
            assert_eq!(x64(reg, size), Some(format!("R{reg}{suffix}")));
        }
    }
    for reg in 0..16 {
        assert_eq!(x64(reg + 17, 8), Some(format!("XMM{reg}")));
    }
    assert_eq!(x64(16, 8), None);
    let arm64 = |reg, size| name(Architecture::Aarch64, reg, size);
    for reg in 0..29 {
        // Microsoft names `x16` and `x17` by their use between calls.
        let whole = match reg {
            16 => "IP0".to_owned(),
            17 => "IP1".to_owned(),
            _ => format!("X{reg}"),
        };
        assert_eq!(arm64(reg, 8), Some(whole));
        assert_eq!(arm64(reg, 1), Some(format!("W{reg}")));
        assert_eq!(arm64(reg, 4), Some(format!("W{reg}")));
    }
    for (reg, expected) in (29..).zip(["FP", "LR", "SP"]) {
        assert_eq!(arm64(reg, 8).as_deref(), Some(expected));
    }
    for reg in 0..32 {
        assert_eq!(arm64(reg + 64, 4), Some(format!("S{reg}")));
        assert_eq!(arm64(reg + 64, 8), Some(format!("D{reg}")));
    }
    assert_eq!(arm64(32, 8), None);
}
