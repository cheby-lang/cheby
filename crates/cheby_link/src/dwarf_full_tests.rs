//! Tests of full debug info in replayed objects (D-2644 to D-2647): a
//! record with inline scopes and variables replayed at
//! [`DebugInfo::Full`], read back with `gimli`: each variable under its
//! subprogram with its name, its type and its location list, the inlined
//! calls nested with their code, abstract origins and call sites, and the
//! same object without them at [`DebugInfo::Lines`].

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "test arithmetic on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::borrow::Cow;
use std::collections::BTreeMap;

use ::object::read::{Object as _, ObjectSection as _, ObjectSymbol as _};
use ::object::{RelocationTarget, SymbolKind};

use cheby_codegen_clif::SourceRow;
use cheby_codegen_clif::isa;
use cheby_codegen_clif::record::{
    CodeRecord, FunctionDebug, RecordContents, RecordData, RecordDataReloc, RecordDebug,
    RecordFunction, RecordScope, RecordSymbol, RecordUnwind, RecordVar, Repr,
    SymbolKind as RecordKind, SymbolLinkage, VarLoc, VarRange,
};

use crate::object::{DebugInfo, replay, replay_with};

fn triple() -> String {
    format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
}

fn var(name: &str, ty: &str, repr: Repr, param: bool, ranges: Vec<VarRange>) -> RecordVar {
    RecordVar {
        name: name.to_owned(),
        ty: ty.to_owned(),
        repr,
        param,
        ranges,
    }
}

const fn range(start: u32, end: u32, loc: VarLoc) -> VarRange {
    VarRange { start, end, loc }
}

fn scope(name: &str, parent: u32, call: Option<&str>) -> RecordScope {
    RecordScope {
        name: name.to_owned(),
        parent,
        call: call.map(str::to_owned),
        tail: false,
    }
}

/// `f` (64 bytes) with three variables and two nested inline scopes, and
/// `g` (32 bytes) inlining `app::check` too, in `src/main.cheby`.
pub(crate) fn record() -> CodeRecord {
    let symbol = |name: &str| RecordSymbol {
        name: name.to_owned(),
        kind: RecordKind::Function,
        linkage: SymbolLinkage::Local,
    };
    let row = |offset, line| SourceRow {
        offset,
        line,
        column: 3,
    };
    let f = FunctionDebug {
        scopes: vec![
            scope("app::check", 0, Some("src/main.cheby:4:3")),
            scope("std::list::map", 1, Some("src/util.cheby:9:5")),
        ],
        // Own code to 8, `check` to 16, `map` inside it to 24, `check`
        // again to 32, then own code.
        scope_rows: vec![(8, 1), (16, 2), (24, 1), (32, 0)],
        vars: vec![
            var(
                "count",
                "Int",
                Repr::Int,
                true,
                vec![
                    range(0, 20, VarLoc::Reg(5)),
                    range(20, 40, VarLoc::Frame(-24)),
                ],
            ),
            var(
                "factor",
                "Float",
                Repr::Float,
                true,
                vec![range(4, 10, VarLoc::Reg(17))],
            ),
            var("items", "List<Int>", Repr::Value, false, Vec::new()),
            var(
                "port",
                "Port",
                Repr::Int,
                false,
                vec![range(40, 48, VarLoc::Reg(3))],
            ),
        ],
    };
    let g = FunctionDebug {
        scopes: vec![scope("app::check", 0, None)],
        scope_rows: vec![(4, 1), (12, 0), (20, 1)],
        vars: Vec::new(),
    };
    let function = |symbol, len| RecordFunction {
        symbol,
        align: 16,
        bytes: vec![0; len],
        relocs: Vec::new(),
        positions: vec![row(0, 3), row(8, 4)],
    };
    CodeRecord {
        symbols: vec![symbol("cb$fn$app$f"), symbol("cb$fn$app$g")],
        functions: vec![function(0, 64), function(1, 32)],
        data: Vec::new(),
        source: Some("src/main.cheby".to_owned()),
        profile: cheby_mir::Profile::Debug,
        debug: RecordDebug::of(&[f, g]),
        unwind: RecordUnwind::default(),
    }
}

/// [`record`] with a string and a word that names it in `data`, and with
/// variables of `f` that are constants (D-3227): numbers, the string's
/// address, the value in the word, and one that is a constant first and in a
/// register then.
pub(crate) fn constants_record() -> CodeRecord {
    let mut record = record();
    let (text, word) = (2, 3);
    for name in ["cb$str$app$0", "cb$imp$app$0"] {
        record.symbols.push(RecordSymbol {
            name: name.to_owned(),
            kind: RecordKind::Data { writable: false },
            linkage: SymbolLinkage::Local,
        });
    }
    // The string names the word, so that a linker which keeps the one keeps
    // the other.
    record.data = vec![
        RecordData {
            symbol: word,
            align: Some(8),
            contents: RecordContents::Bytes(WORD.to_le_bytes().to_vec()),
            relocs: Vec::new(),
        },
        RecordData {
            symbol: text,
            align: Some(8),
            contents: RecordContents::Bytes([*TEXT, [0; 8]].concat()),
            relocs: vec![RecordDataReloc {
                offset: 8,
                symbol: word,
                addend: 0,
            }],
        },
    ];
    let all = |loc| vec![range(8, 64, loc)];
    let half = VarLoc::Const(0.5_f64.to_bits());
    let mut debug = record.function_debug().unwrap();
    debug[0].vars = vec![
        var("small", "Int", Repr::Int, false, all(VarLoc::Const(7))),
        var(
            "minus",
            "Int",
            Repr::Int,
            false,
            all(VarLoc::Const(u64::MAX)),
        ),
        var("half", "Float", Repr::Float, false, all(half)),
        var("yes", "Bool", Repr::Bool, false, all(VarLoc::Const(1))),
        var(
            "text",
            "String",
            Repr::Value,
            false,
            all(VarLoc::Object(text)),
        ),
        var(
            "none",
            "Option<Int>",
            Repr::Value,
            false,
            all(VarLoc::Word(word)),
        ),
        var(
            "mixed",
            "Int",
            Repr::Int,
            false,
            vec![range(0, 8, VarLoc::Const(7)), range(8, 16, VarLoc::Reg(3))],
        ),
    ];
    record.debug = RecordDebug::of(&debug);
    record
}

/// The first bytes of the string of [`constants_record`], and its word.
pub(crate) const TEXT: &[u8; 8] = b"a string";
pub(crate) const WORD: u64 = 0x1234_5678;

/// The DWARF sections of `bytes` with every relocation applied, as
/// `dwarf_tests.rs` reads them.
fn relocated(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let file = ::object::File::parse(bytes).unwrap();
    let mut out = BTreeMap::new();
    for section in file.sections() {
        let name = section.name().unwrap();
        let Some(rest) = name.strip_prefix(".debug_") else {
            continue;
        };
        let mut data = section.data().unwrap().to_vec();
        for (offset, reloc) in section.relocations() {
            let at = offset as usize;
            let size = usize::from(reloc.size() / 8);
            let target = match reloc.target() {
                RelocationTarget::Symbol(index) => file.symbol_by_index(index).unwrap().address(),
                RelocationTarget::Section(index) => file.section_by_index(index).unwrap().address(),
                other => panic!("{other:?}"),
            };
            let value = (target.cast_signed() + reloc.addend()).cast_unsigned();
            data[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
        }
        out.insert(format!(".debug_{rest}"), data);
    }
    out
}

/// The address of the function `name` in the object `bytes`.
fn address(bytes: &[u8], name: &str) -> u64 {
    let file = ::object::File::parse(bytes).unwrap();
    file.symbols()
        .find(|s| s.kind() == SymbolKind::Text && s.name().is_ok_and(|n| n == name))
        .unwrap_or_else(|| panic!("no {name}"))
        .address()
}

/// One entry of the DWARF tree, as the tests compare it: its depth, its
/// tag and a line of its attributes.
type Entry = (isize, String, String);

/// Every entry below the compile unit, in order, with the attributes the
/// tests check written out: names, types by name, locations as their
/// ranges and expression bytes, code ranges, abstract origins by name and
/// call sites with their file's name.
fn entries(sections: &BTreeMap<String, Vec<u8>>) -> Vec<Entry> {
    let load = |id: gimli::SectionId| -> Result<Cow<'_, [u8]>, gimli::Error> {
        Ok(sections
            .get(id.name())
            .map_or(Cow::Borrowed(&[][..]), |d| Cow::Borrowed(d.as_slice())))
    };
    let owned = gimli::DwarfSections::load(load).unwrap();
    let dwarf = owned.borrow(|s| gimli::EndianSlice::new(s, gimli::LittleEndian));
    let mut headers = dwarf.units();
    let header = headers.next().unwrap().unwrap();
    assert!(headers.next().unwrap().is_none(), "one unit");
    let unit = dwarf.unit(header).unwrap();
    let text = |value| {
        dwarf
            .attr_string(&unit, value)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    let name_at = |offset: gimli::UnitOffset| {
        let entry = unit.entry(offset).unwrap();
        text(entry.attr_value(gimli::DW_AT_name).unwrap())
    };
    let files: Vec<String> = unit
        .line_program
        .as_ref()
        .unwrap()
        .header()
        .file_names()
        .iter()
        .map(|f| text(f.path_name()))
        .collect();
    let mut out = Vec::new();
    let mut cursor = unit.entries();
    while let Some(entry) = cursor.next_dfs().unwrap() {
        let depth = entry.depth();
        if entry.tag() == gimli::DW_TAG_compile_unit {
            continue;
        }
        let mut attrs = Vec::new();
        for attr in entry.attrs() {
            let value = match (attr.name(), attr.value()) {
                (gimli::DW_AT_name, v) => text(v),
                (
                    gimli::DW_AT_type | gimli::DW_AT_abstract_origin,
                    gimli::AttributeValue::UnitRef(o),
                ) => name_at(o),
                (gimli::DW_AT_location, v) => {
                    let offset = dwarf.attr_locations_offset(&unit, v).unwrap().unwrap();
                    let mut locs = dwarf.locations(&unit, offset).unwrap();
                    let mut parts = Vec::new();
                    while let Some(loc) = locs.next().unwrap() {
                        parts.push(format!(
                            "{:#x}..{:#x} {:02x?}",
                            loc.range.begin,
                            loc.range.end,
                            loc.data.0.slice()
                        ));
                    }
                    parts.join(", ")
                }
                (gimli::DW_AT_ranges, v) => {
                    let offset = dwarf.attr_ranges_offset(&unit, v).unwrap().unwrap();
                    let mut ranges = dwarf.ranges(&unit, offset).unwrap();
                    let mut parts = Vec::new();
                    while let Some(r) = ranges.next().unwrap() {
                        parts.push(format!("{:#x}..{:#x}", r.begin, r.end));
                    }
                    parts.join(", ")
                }
                (gimli::DW_AT_call_file, gimli::AttributeValue::FileIndex(i)) => {
                    files[i as usize - 1].clone()
                }
                (gimli::DW_AT_frame_base, gimli::AttributeValue::Exprloc(e)) => {
                    format!("{:02x?}", e.0.slice())
                }
                (_, gimli::AttributeValue::Addr(a)) => format!("{a:#x}"),
                (_, gimli::AttributeValue::Udata(n)) => n.to_string(),
                (_, gimli::AttributeValue::Data1(n)) => n.to_string(),
                (_, v) => format!("{v:?}"),
            };
            attrs.push(format!("{}={value}", attr.name()));
        }
        out.push((depth, entry.tag().to_string(), attrs.join(" ")));
    }
    out
}

/// D-2645 to D-2647 on the host's ELF: the base types and the typedef of
/// a refined alias, each variable with its type and its locations, the
/// frame base, and the inline scopes nested with their code, origins and
/// call sites, a call in another file listed in the line program.
// @decisions: D-2647
#[test]
fn dwarf_full_read_back() {
    let bytes = replay_with(
        &record(),
        isa::isa_for(&triple()).unwrap(),
        "app",
        DebugInfo::Full,
    )
    .unwrap();
    let sections = relocated(&bytes);
    assert!(sections.contains_key(".debug_loc"), "{:?}", sections.keys());
    let (f, g) = (
        address(&bytes, "cb$fn$app$f"),
        address(&bytes, "cb$fn$app$g"),
    );
    let frame = if cfg!(target_arch = "x86_64") {
        0x56
    } else {
        0x6d
    };
    let lines: Vec<String> = entries(&sections)
        .into_iter()
        .map(|(depth, tag, attrs)| format!("{depth} {tag} {attrs}"))
        .collect();
    let expected = [
        format!(
            "1 DW_TAG_subprogram DW_AT_name=cb$fn$app$f DW_AT_low_pc={f:#x} DW_AT_high_pc={:#x} DW_AT_frame_base=[{frame:02x}]",
            f + 64
        ),
        format!(
            "2 DW_TAG_formal_parameter DW_AT_name=count DW_AT_type=Int DW_AT_location={:#x}..{:#x} [55], {:#x}..{:#x} [91, 78]",
            f,
            f + 20,
            f + 20,
            f + 40
        ),
        format!(
            "2 DW_TAG_formal_parameter DW_AT_name=factor DW_AT_type=Float DW_AT_location={:#x}..{:#x} [61]",
            f + 4,
            f + 10
        ),
        "2 DW_TAG_variable DW_AT_name=items DW_AT_type=List<Int>".to_owned(),
        format!(
            "2 DW_TAG_variable DW_AT_name=port DW_AT_type=Port DW_AT_location={:#x}..{:#x} [53]",
            f + 40,
            f + 48
        ),
        format!(
            "2 DW_TAG_inlined_subroutine DW_AT_abstract_origin=app::check DW_AT_low_pc={:#x} DW_AT_high_pc={:#x} DW_AT_call_file=main.cheby DW_AT_call_line=4 DW_AT_call_column=3",
            f + 8,
            f + 32
        ),
        format!(
            "3 DW_TAG_inlined_subroutine DW_AT_abstract_origin=std::list::map DW_AT_low_pc={:#x} DW_AT_high_pc={:#x} DW_AT_call_file=util.cheby DW_AT_call_line=9 DW_AT_call_column=5",
            f + 16,
            f + 24
        ),
        format!(
            "1 DW_TAG_subprogram DW_AT_name=cb$fn$app$g DW_AT_low_pc={g:#x} DW_AT_high_pc={:#x}",
            g + 32
        ),
        format!(
            "2 DW_TAG_inlined_subroutine DW_AT_abstract_origin=app::check DW_AT_ranges={:#x}..{:#x}, {:#x}..{:#x}",
            g + 4,
            g + 12,
            g + 20,
            g + 32
        ),
        "1 DW_TAG_base_type DW_AT_name=long DW_AT_encoding=Encoding(DwAte(5)) DW_AT_byte_size=8".to_owned(),
        "1 DW_TAG_base_type DW_AT_name=double DW_AT_encoding=Encoding(DwAte(4)) DW_AT_byte_size=8".to_owned(),
        "1 DW_TAG_base_type DW_AT_name=unsigned long DW_AT_encoding=Encoding(DwAte(7)) DW_AT_byte_size=8"
            .to_owned(),
        "1 DW_TAG_typedef DW_AT_name=Int DW_AT_type=long".to_owned(),
        "1 DW_TAG_typedef DW_AT_name=Float DW_AT_type=double".to_owned(),
        "1 DW_TAG_typedef DW_AT_name=cheby_value DW_AT_type=unsigned long".to_owned(),
        "1 DW_TAG_typedef DW_AT_name=List<Int> DW_AT_type=cheby_value".to_owned(),
        "1 DW_TAG_typedef DW_AT_name=Port DW_AT_type=long".to_owned(),
        "1 DW_TAG_subprogram DW_AT_name=app::check DW_AT_inline=Inline(DwInl(1))".to_owned(),
        "1 DW_TAG_subprogram DW_AT_name=std::list::map DW_AT_inline=Inline(DwInl(1))".to_owned(),
    ];
    let mut sorted = lines.clone();
    sorted.sort();
    let mut want = expected.to_vec();
    want.sort();
    assert_eq!(sorted, want, "{lines:#?}");
}

/// D-3227: a variable that is a constant has the constant for its place: the
/// number, the address of the object, or the memory that holds the value.
// @decisions: D-3227
#[test]
fn dwarf_full_constants() {
    let isa = isa::isa_for(&triple()).unwrap();
    let bytes = replay_with(&constants_record(), isa, "app", DebugInfo::Full).unwrap();
    let f = address(&bytes, "cb$fn$app$f");
    let found = entries(&relocated(&bytes));
    let at = |name: &str| {
        let file = ::object::File::parse(&*bytes).unwrap();
        let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
        symbol.address().to_le_bytes().to_vec()
    };
    let half = 0.5_f64.to_le_bytes().to_vec();
    let (text, word) = (at("cb$str$app$0"), at("cb$imp$app$0"));
    let (constant, address, stack, implicit) = (0x11, 0x03, 0x9f, 0x9e);
    for (name, from, to, expression) in [
        ("small", 8, 64, vec![constant, 7, stack]),
        ("minus", 8, 64, vec![constant, 0x7f, stack]),
        ("half", 8, 64, [vec![implicit, 8], half].concat()),
        ("yes", 8, 64, vec![0x31, stack]),
        ("text", 8, 64, [vec![address], text, vec![stack]].concat()),
        ("none", 8, 64, [vec![address], word].concat()),
        ("mixed", 0, 8, vec![constant, 7, stack]),
    ] {
        let (_, _, attrs) = found
            .iter()
            .find(|(_, _, attrs)| attrs.contains(&format!("DW_AT_name={name} ")))
            .unwrap();
        let place = format!("={:#x}..{:#x} {expression:02x?}", f + from, f + to);
        assert!(attrs.contains(&place), "no {place} in {attrs}");
    }
}

/// D-3261: a variable that is the address of an object is read from the
/// module record, whose pointer to its strings the loader moves with the
/// executable: that pointer, plus the distance from the strings to the
/// object. LLDB does not move an address that is a value. The pointer is
/// the one that the record has once its function table is gone.
// @decisions: D-3227, D-3261
#[test]
fn dwarf_full_constants_move_with_the_program() {
    let isa = isa::isa_for(&triple()).unwrap();
    let mut record = constants_record();
    let module = u32::try_from(record.symbols.len()).unwrap();
    record.symbols.push(RecordSymbol {
        name: "cb$mod$app".to_owned(),
        kind: RecordKind::Data { writable: false },
        linkage: SymbolLinkage::Hidden,
    });
    // One string of 8 bytes after the header and the entry of `f`.
    let mut bytes = vec![0; 128 + 40 + 8];
    bytes[0] = 8;
    bytes[80] = 1;
    let reloc = |offset, symbol, addend| RecordDataReloc {
        offset,
        symbol,
        addend,
    };
    record.data.push(RecordData {
        symbol: module,
        align: Some(8),
        contents: RecordContents::Bytes(bytes),
        relocs: vec![
            reloc(88, module, 128),
            reloc(8, module, 128 + 40),
            reloc(128, 0, 0),
        ],
    });
    let bytes = replay_with(&record, isa, "app", DebugInfo::Full).unwrap();
    let file = ::object::File::parse(&*bytes).unwrap();
    let place = file.section_by_name(".debug_loc").unwrap();
    // Each address of the one expression, by the section it is in.
    let named = |name: &str| {
        let symbol = file.symbols().find(|s| s.name() == Ok(name)).unwrap();
        (symbol.section_index().unwrap(), symbol.address())
    };
    let ((text, text_at), (this, this_at)) = (named("cb$str$app$0"), named("cb$mod$app"));
    let data = place.data().unwrap();
    let address = |at: u64| {
        let (_, reloc) = place.relocations().find(|(offset, _)| *offset == at)?;
        let RelocationTarget::Symbol(index) = reloc.target() else {
            return None;
        };
        let symbol = file.symbol_by_index(index).unwrap();
        let value = symbol.address().cast_signed() + reloc.addend();
        Some((symbol.section_index()?, value.cast_unsigned()))
    };
    let found = (0..data.len() - 31).any(|at| {
        let ops = [0, 9, 10, 19, 20, 29, 30].map(|op| data[at + op]);
        let places = [1, 11, 21].map(|op| address((at + op) as u64));
        ops == [0x03, 0x06, 0x03, 0x22, 0x03, 0x1c, 0x9f]
            && places
                == [
                    Some((this, this_at + 8)),
                    Some((text, text_at)),
                    Some((this, this_at + 128)),
                ]
    });
    assert!(found, "{data:02x?}");
}

/// D-2644: line tables only by default, so the same record gives the
/// object it gave before full debug info, and two full replays are the
/// same bytes (D-264).
// @decisions: D-2644
#[test]
fn dwarf_full_only_when_asked() {
    let isa = || isa::isa_for(&triple()).unwrap();
    let lines = replay(&record(), isa(), "app").unwrap();
    let mut bare = record();
    bare.debug = RecordDebug::default();
    assert_eq!(lines, replay(&bare, isa(), "app").unwrap());
    let full = replay_with(&record(), isa(), "app", DebugInfo::Full).unwrap();
    assert_ne!(lines, full);
    assert_eq!(
        full,
        replay_with(&record(), isa(), "app", DebugInfo::Full).unwrap()
    );
    let entries = entries(&relocated(&lines));
    assert!(
        entries.iter().all(|(_, tag, _)| tag == "DW_TAG_subprogram"),
        "{entries:#?}"
    );
}
