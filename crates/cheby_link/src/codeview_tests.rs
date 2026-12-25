//! Tests of the `CodeView` records (D-2480, D-3212): the exact bytes of a
//! small module, a name past a record's size, and lines and places past the
//! short forms. `pdb_tests.rs` reads whole PDBs.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]

use ::object::Architecture;

use cheby_codegen_clif::SourceRow;
use cheby_codegen_clif::record::{FunctionDebug, RecordDebug};

use crate::codeview::{MAX_NAME, Place, module};
use crate::dwarf::DebugInfo;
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
