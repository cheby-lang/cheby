//! Source positions in code generation (D-938): `set_srcloc` from each
//! statement's position, the rows of each function, and positions in the
//! code record (version 2). Positions change no machine code, no
//! relocation and no CLIF dump (D-1171).

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "test arithmetic on small, known values"
)]

use cheby_iface::ModuleId;
use cheby_mir::{Const, DebugVar, Local, MirModule, Pos, PosRef, Positions, UnitKind, VarScope};

use crate::record::{
    CodeRecord, FunctionDebug, RECORD_VERSION, RecordDebug, RecordError, RecordUnwind, RecordVar,
    RecordingModule, Repr, SymbolKind, VarLoc, VarRange,
};
use crate::record_tests::{code, code_model_unit, located_unit, named, record};
use crate::{CodegenOptions, SourceRow, UnitCx, compile_unit, isa};

/// `unit` with positions: statement `i` of block `b` of function `n` at
/// line `10 n + b + 1`, column `i + 1`, the terminator after the
/// statements, each function's entry at line `100 + n`, column 4, and
/// the unit's source `src/main.cheby`.
fn with_positions(mut unit: MirModule) -> MirModule {
    unit.source = Some("src/main.cheby".into());
    for (n, f) in unit.functions.iter_mut().enumerate() {
        let mut table = Vec::new();
        for (b, block) in f.blocks.iter_mut().enumerate() {
            block.pos = (0..=block.stmts.len())
                .map(|i| {
                    table.push(Pos {
                        line: (10 * n + b + 1) as u32,
                        column: (i + 1) as u32,
                    });
                    PosRef::from_bits(table.len() as u32)
                })
                .collect();
        }
        table.push(Pos {
            line: (100 + n) as u32,
            column: 4,
        });
        let entry = PosRef::from_bits(table.len() as u32);
        f.positions = Positions {
            table,
            entry,
            ..Positions::default()
        };
    }
    unit
}

/// The units the tests run on: every kind of code without positions.
fn units() -> [MirModule; 3] {
    [
        code_model_unit(),
        located_unit(code()),
        located_unit(UnitKind::Tests(ModuleId::from_u32(1))),
    ]
}

/// The CLIF text of each function of `unit` compiled alone, and what it
/// defined.
fn compiled(unit: &MirModule) -> (Vec<String>, Vec<crate::DefinedCode>) {
    let mut module = RecordingModule::new(isa::host_isa().unwrap());
    let code = compile_unit(
        &mut module,
        unit,
        &UnitCx {
            named_outside: &named,
        },
        &CodegenOptions {
            capture_clif: true,
            ..CodegenOptions::default()
        },
    )
    .unwrap();
    (code.clif, code.defined)
}

/// What `unit` compiled alone with `opts` defined, its ISA at
/// `opts.opt_level`.
fn defined_with(unit: &MirModule, opts: &CodegenOptions) -> Vec<crate::DefinedCode> {
    let mut module = RecordingModule::new(isa::host_isa_with(opts.opt_level).unwrap());
    let ucx = UnitCx {
        named_outside: &named,
    };
    compile_unit(&mut module, unit, &ucx, opts).unwrap().defined
}

/// Release code (`opt_level=speed`, direct calls) keeps what code
/// generation relies on at `none`: every call with a location keeps its
/// call site, with the same location and a return offset inside the
/// function, in increasing order; the rows stay sorted by strictly
/// increasing offset inside the code; and no libcall appears, which the
/// compile itself checks (`define_with_stats` refuses one).
// @decisions: D-1769
#[test]
fn release_code_keeps_call_sites_and_sorted_rows() {
    let release = CodegenOptions {
        call_mode: crate::CallMode::Direct,
        opt_level: crate::OptLevel::Speed,
        profile: cheby_mir::Profile::Release,
        ..CodegenOptions::default()
    };
    let mut sites = 0;
    for unit in units() {
        let unit = with_positions(unit);
        let debug = defined_with(&unit, &CodegenOptions::default());
        let fast = defined_with(&unit, &release);
        assert_eq!(debug.len(), fast.len(), "{}", unit.path);
        for (d, r) in debug.iter().zip(&fast) {
            let locations = |code: &crate::DefinedCode| -> Vec<String> {
                code.sites.iter().map(|s| s.location.clone()).collect()
            };
            assert_eq!(locations(d), locations(r), "{}", unit.path);
            assert!(
                r.sites
                    .windows(2)
                    .all(|w| w[0].ret_offset < w[1].ret_offset),
                "{}",
                unit.path
            );
            assert!(r.sites.iter().all(|s| s.ret_offset <= r.len));
            assert!(
                r.positions.windows(2).all(|w| w[0].offset < w[1].offset),
                "{:?}",
                r.positions
            );
            assert!(r.positions.iter().all(|p| p.offset < r.len));
            sites += r.sites.len();
        }
    }
    assert!(sites > 0, "the units have no located call");
}

/// The machine code is the same with and without positions: every
/// function's bytes and relocations, every symbol and data object; only
/// the rows and the source differ.
#[test]
fn positions_change_no_machine_code() {
    for unit in units() {
        let plain = record(&unit);
        let positioned = record(&with_positions(unit.clone()));
        assert_eq!(plain.symbols, positioned.symbols, "{}", unit.path);
        assert_eq!(plain.data, positioned.data, "{}", unit.path);
        assert_eq!(plain.functions.len(), positioned.functions.len());
        for (a, b) in plain.functions.iter().zip(&positioned.functions) {
            assert_eq!(a.symbol, b.symbol);
            assert_eq!(a.bytes, b.bytes, "{}", unit.path);
            assert_eq!(a.relocs, b.relocs, "{}", unit.path);
            assert_eq!(a.positions.len(), 0);
        }
        assert!(plain.source.is_none());
        assert_eq!(positioned.source.as_deref(), Some("src/main.cheby"));
        assert!(
            positioned.functions.iter().any(|f| !f.positions.is_empty()),
            "{}",
            unit.path
        );
    }
}

/// D-2645: value labels change no machine code either. Every local of
/// `unit` with positions is made a source binding, which debug code
/// labels, and every function's bytes and relocations, every symbol and
/// data object stay the same, while the record gains variables with
/// places, which its encoding keeps.
#[test]
fn variables_change_no_machine_code() {
    let mut located = 0;
    for unit in units() {
        let plain = record(&with_positions(unit.clone()));
        let mut labeled = with_positions(unit.clone());
        for f in &mut labeled.functions {
            f.positions.vars = (0..f.locals.len())
                .map(|i| DebugVar {
                    local: Local::from_u32(i as u32),
                    name: format!("v{i}").into(),
                    ty: "Int".into(),
                    scope: VarScope::WHOLE,
                    constant: (i % 3 == 0).then_some(Const::Bool(true)),
                })
                .collect();
        }
        let labeled = record(&labeled);
        // The variables survive the encoding, and a range past the code
        // is refused.
        assert_eq!(labeled.check(), Ok(()));
        assert_eq!(CodeRecord::decode(&labeled.encode()).unwrap(), labeled);
        let mut bad = labeled.clone();
        let debug = labeled.function_debug().unwrap();
        let mut past = debug.clone();
        if let Some(var) = past
            .iter_mut()
            .flat_map(|f| f.vars.iter_mut())
            .find(|v| !v.ranges.is_empty())
        {
            var.ranges[0].end = u32::MAX;
            bad.debug = RecordDebug::of(&past);
            assert!(bad.function_debug().is_err(), "{}", unit.path);
        }
        assert_eq!(plain.symbols, labeled.symbols, "{}", unit.path);
        assert_eq!(plain.data, labeled.data, "{}", unit.path);
        assert_eq!(plain.functions.len(), labeled.functions.len());
        assert_eq!(plain.functions, labeled.functions, "{}", unit.path);
        for (a, b) in plain.function_debug().unwrap().iter().zip(&debug) {
            assert_eq!(a.vars.len(), 0);
            located += b.vars.iter().filter(|v| !v.ranges.is_empty()).count();
        }
    }
    assert!(located > 0, "no variable has a place");
}

/// `Decls::describe` prints no source location (D-869's debug tags and
/// D-938's locations are metadata): a function's CLIF text is the same
/// with and without positions (D-1171).
#[test]
fn positions_dump_unchanged() {
    for unit in units() {
        let (plain, _) = compiled(&unit);
        let (positioned, defined) = compiled(&with_positions(unit.clone()));
        assert_eq!(plain, positioned, "{}", unit.path);
        assert!(plain.iter().all(|text| !text.contains(" @")), "{plain:#?}");
        assert!(defined.iter().any(|d| !d.positions.is_empty()));
    }
}

/// A function's rows (D-938): sorted by strictly increasing offset inside
/// its code, each a position of the function's table, the first at the
/// entry's position (the prologue and the stack check), and no two
/// consecutive rows at one line and column.
#[test]
fn positions_rows_follow_the_statements() {
    let unit = with_positions(located_unit(code()));
    let (_, defined) = compiled(&unit);
    let lines: Vec<u32> = unit
        .functions
        .iter()
        .flat_map(|f| f.positions.table.iter().map(|p| p.line))
        .collect();
    let mut with_rows = 0;
    for d in &defined {
        if d.positions.is_empty() {
            continue;
        }
        with_rows += 1;
        assert!(
            d.positions.windows(2).all(|w| w[0].offset < w[1].offset),
            "{:?}",
            d.positions
        );
        assert!(d.positions.iter().all(|r| r.offset < d.len));
        assert!(d.positions.iter().all(|r| lines.contains(&r.line)));
        assert!(
            d.positions
                .windows(2)
                .all(|w| (w[0].line, w[0].column) != (w[1].line, w[1].column))
        );
        // The entry (prologue, stack check) first: line 100 or 101.
        assert!(
            d.positions[0].line >= 100 && d.positions[0].column == 4,
            "{:?}",
            d.positions
        );
    }
    assert!(with_rows >= 2, "{defined:?}");
}

/// A record with positions survives its encoding both ways, names its
/// source once, and keeps each function's rows.
#[test]
fn record_positions_round_trip() {
    for unit in units() {
        let r = record(&with_positions(unit));
        assert_eq!(r.source.as_deref(), Some("src/main.cheby"));
        let bytes = r.encode();
        let decoded = CodeRecord::decode(&bytes).unwrap();
        assert_eq!(decoded, r);
        assert_eq!(decoded.encode(), bytes);
        // The path once, right after the version and the profile: 1, its
        // length, its bytes.
        let path = b"src/main.cheby";
        assert_eq!(bytes[8], 0);
        assert_eq!(bytes[9], 1);
        assert_eq!(bytes[10..14], (path.len() as u32).to_le_bytes());
        assert_eq!(&bytes[14..14 + path.len()], path);
    }
}

/// One unit with positions compiled twice gives the same record bytes
/// (D-264): the rows depend only on the unit.
#[test]
fn record_positions_same_unit_twice_same_bytes() {
    let unit = with_positions(code_model_unit());
    assert_eq!(record(&unit).encode(), record(&unit).encode());
}

/// A record of version 1, which had no positions, is refused like any
/// other version, and the version is 8 (D-938; 3 since the module records
/// name their functions, D-1041; 4 since records hold their profile; 5
/// since they hold debug info, D-2645; 6 since they hold it in one
/// piece, D-3103; 7 since they hold unwind data, D-3210; 8 since a
/// variable can be a constant, D-3227).
#[test]
fn record_positions_old_version_refused() {
    assert_eq!(RECORD_VERSION, 8);
    let mut bytes = record(&with_positions(code_model_unit())).encode();
    bytes[4..8].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(CodeRecord::decode(&bytes), Err(RecordError::Version(1)));
}

/// What a record refuses about positions: an absolute or otherwise not
/// diagnostic source path (D-421), rows without a source, rows out of
/// order, outside their function or at line or column 0, and numbers not
/// in their shortest LEB128 form.
#[test]
fn record_positions_checked() {
    let good = record(&with_positions(code_model_unit()));
    assert_eq!(good.check(), Ok(()));
    for source in [
        "/abs/src/main.cheby",
        "C:/src/main.cheby",
        "src\\main.cheby",
        "../main.cheby",
        "src//main.cheby",
        "./src/main.cheby",
        "",
    ] {
        let mut bad = good.clone();
        bad.source = Some(source.to_owned());
        assert!(
            matches!(bad.check(), Err(RecordError::Malformed(_))),
            "{source}"
        );
        assert!(CodeRecord::decode(&bad.encode()).is_err(), "{source}");
    }
    let k = good
        .functions
        .iter()
        .position(|f| f.positions.len() >= 2)
        .unwrap();
    let mut no_source = good.clone();
    no_source.source = None;
    assert_eq!(
        no_source.check(),
        Err(RecordError::Malformed("positions without a source"))
    );
    let mut swapped = good.clone();
    swapped.functions[k].positions.swap(0, 1);
    assert!(swapped.check().is_err());
    let mut outside = good.clone();
    let len = outside.functions[k].bytes.len() as u32;
    outside.functions[k].positions.push(SourceRow {
        offset: len,
        line: 1,
        column: 1,
    });
    assert!(outside.check().is_err());
    let mut zero = good.clone();
    zero.functions[k].positions[0].line = 0;
    assert!(zero.check().is_err());
    assert!(CodeRecord::decode(&zero.encode()).is_err());
    // A row's column 1 written as two bytes, `0x81 0x00`, is refused.
    let mut one = good;
    for f in &mut one.functions {
        f.positions.clear();
    }
    one.functions[0].positions = vec![SourceRow {
        offset: 0,
        line: 1,
        column: 1,
    }];
    let bytes = one.encode();
    let short = [0, 0, 1];
    let at = bytes
        .windows(short.len() + 4)
        .position(|w| w[..4] == 1_u32.to_le_bytes() && w[4..] == short)
        .unwrap()
        + 4;
    let mut long = bytes[..at + 2].to_vec();
    long.extend_from_slice(&[0x81, 0x00]);
    long.extend_from_slice(&bytes[at + 3..]);
    assert_eq!(CodeRecord::decode(&bytes), Ok(one));
    assert!(CodeRecord::decode(&long).is_err());
}

/// D-3227: the place of a constant survives the encoding, and one that
/// names no symbol of the record, or a function, is refused.
// @decisions: D-3227
#[test]
fn debug_info_names_data_objects() {
    let good = record(&with_positions(code_model_unit()));
    let symbol = |data: bool| {
        let mut kinds = good.symbols.iter().map(|s| s.kind);
        kinds
            .position(|kind| matches!(kind, SymbolKind::Data { .. }) == data)
            .unwrap() as u32
    };
    let with = |loc| {
        let mut debug = vec![FunctionDebug::default(); good.functions.len()];
        debug[0].vars.push(RecordVar {
            name: "v".into(),
            ty: "String".into(),
            repr: Repr::Value,
            param: false,
            ranges: vec![VarRange {
                start: 0,
                end: 1,
                loc,
            }],
        });
        let mut r = good.clone();
        r.debug = RecordDebug::of(&debug);
        (r, debug)
    };
    let data = symbol(true);
    for loc in [
        VarLoc::Const(0),
        VarLoc::Const(u64::MAX),
        VarLoc::Object(data),
        VarLoc::Word(data),
    ] {
        let (r, debug) = with(loc);
        assert_eq!(r.check(), Ok(()));
        assert_eq!(CodeRecord::decode(&r.encode()).unwrap(), r);
        assert_eq!(r.function_debug().unwrap(), debug);
    }
    let past = good.symbols.len() as u32;
    for loc in [
        VarLoc::Object(past),
        VarLoc::Word(past),
        VarLoc::Object(symbol(false)),
    ] {
        assert!(with(loc).0.function_debug().is_err(), "{loc:?}");
    }
}

/// D-3103: a record takes its debug info as bytes, which only
/// [`CodeRecord::function_debug`] reads and refuses: cut short, with a byte
/// more, or of another number of functions.
#[test]
fn debug_info_is_read_where_it_is_asked_for() {
    let mut unit = with_positions(code_model_unit());
    for f in &mut unit.functions {
        f.positions.vars = vec![DebugVar {
            local: Local::from_u32(0),
            name: "v".into(),
            ty: "Int".into(),
            scope: VarScope::WHOLE,
            constant: None,
        }];
    }
    let good = record(&unit);
    let debug = good.function_debug().unwrap();
    assert_eq!(debug.len(), good.functions.len());
    assert!(debug.iter().any(|d| !d.is_empty()));
    assert_eq!(RecordDebug::of(&debug), good.debug);
    let some = debug.iter().find(|d| !d.is_empty()).unwrap();
    for count in [debug.len() - 1, debug.len() + 1] {
        assert!(count > 0);
        let mut other = good.clone();
        other.debug = RecordDebug::of(&vec![some.clone(); count]);
        assert_eq!(CodeRecord::decode(&other.encode()), Ok(other.clone()));
        assert!(matches!(
            other.function_debug(),
            Err(RecordError::Malformed(_))
        ));
    }
    let mut none = good;
    none.debug = RecordDebug::default();
    assert!(
        none.function_debug()
            .unwrap()
            .iter()
            .all(FunctionDebug::is_empty)
    );
}

/// D-3210: a record takes its unwind data as bytes too, which only
/// [`CodeRecord::function_unwind`] reads and refuses.
// @decisions: D-3210
#[test]
fn unwind_data_is_read_where_it_is_asked_for() {
    let mut good = record(&with_positions(code_model_unit()));
    let count = good.functions.len();
    assert!(count > 1);
    let mut unwind = vec![Vec::new(); count];
    good.unwind = RecordUnwind::of(&unwind);
    assert!(good.unwind.is_empty());
    assert_eq!(good.function_unwind().unwrap(), unwind);
    unwind[1] = vec![1, 2, 3, 4];
    good.unwind = RecordUnwind::of(&unwind);
    let back = CodeRecord::decode(&good.encode()).unwrap();
    assert_eq!(back.function_unwind().unwrap(), unwind);
    assert_eq!(back, good);
    for bad in [
        vec![vec![0; 4]; count - 1],
        vec![vec![0; 4]; count + 1],
        vec![vec![0; 3]; count],
    ] {
        let mut other = good.clone();
        other.unwind = RecordUnwind::of(&bad);
        assert_eq!(CodeRecord::decode(&other.encode()), Ok(other.clone()));
        assert!(matches!(
            other.function_unwind(),
            Err(RecordError::Malformed(_))
        ));
    }
}
