//! DWARF line tables in replayed objects (D-938), and the DWARF of a whole
//! macOS executable for its `.dSYM` (D-2482, D-2923).
//!
//! When [`crate::object::replay`] turns a code record with positions into
//! an object, [`write()`] adds, through `gimli::write`, a minimal DWARF 4
//! description of the record's code (D-1172):
//!
//! - `.debug_line`: one line program whose only file is the record's
//!   source, D-421's diagnostic path split into a relative directory and a
//!   name (`src` and `main.cheby`); one sequence per function with rows,
//!   one row per source row in address order, ending at the function's
//!   end;
//! - `.debug_info` and `.debug_abbrev`: one compile unit with
//!   `DW_AT_name` the diagnostic path, `DW_AT_producer`, `DW_AT_language`
//!   (`DW_LANG_C99`: DWARF has no code for Cheby, and debuggers inspect
//!   the variables of C, D-2648), `DW_AT_stmt_list`
//!   and the code's ranges (`DW_AT_ranges`, in `.debug_ranges`), and one
//!   `DW_TAG_subprogram` per function, named by its symbol, with its
//!   range; no `DW_AT_comp_dir` and no absolute path anywhere, so the
//!   bytes do not depend on where the build ran (D-264, D-934);
//! - `.debug_str`: the names.
//!
//! Addresses are relocations against the functions' symbols (through the
//! section symbol of their section and their offset in it, as LLVM
//! writes them). In ELF objects the offsets into other DWARF sections are
//! relocations too, since the linker concatenates the sections; Mach-O
//! objects keep them as plain offsets, as Apple's tools expect. The
//! sections are `.debug_*` in ELF and `__DWARF,__debug_*` in Mach-O.
//!
//! The linker leaves the DWARF of Mach-O objects out of the executable
//! (D-1112). [`linked`] writes the same units for all records of a link at
//! once, with the addresses that the linker gave the functions in place of
//! relocations and without the functions it dropped, and
//! [`crate::dsym`] puts them into the `.dSYM`.
//!
//! A record without positions, and the program object (`program.rs`),
//! get no DWARF.

use std::collections::BTreeMap;

use cranelift_module::FuncId;
use cranelift_object::ObjectProduct;
use gimli::write::{
    Address, AttributeValue, Dwarf, DwarfUnit, EndianVec, Expression, FileId, LineProgram,
    LineString, Location, LocationList, Range, RangeList, Sections, StringTable, Unit, UnitEntryId,
    Writer,
};
use gimli::{Encoding, Format, LineEncoding, Register, RunTimeEndian, SectionId};
use object::write::{Object, Relocation, StandardSegment, SymbolId};
use object::{BinaryFormat, RelocationEncoding, RelocationFlags, RelocationKind, SectionKind};

use cheby_codegen_clif::record::{
    CodeRecord, FunctionDebug, RecordFunction, RecordVar, Repr, VarLoc,
};

use crate::LinkError;

/// What `DW_AT_producer` says.
const PRODUCER: &str = concat!("cheby ", env!("CARGO_PKG_VERSION"));

/// Where a function or a data object of the record lies in the object: the
/// symbol to relocate against and the offset from it.
#[derive(Clone, Copy)]
struct Placed {
    symbol: SymbolId,
    offset: u64,
}

/// Adds the DWARF sections of `record` to `product`, whose functions are
/// the record's, `funcs[k]` the id of `record.functions[k]` (D-938). Does
/// nothing for a record without a source or without rows.
///
/// # Errors
///
/// [`LinkError::Object`] if a function is missing from the object or
/// `gimli` or `object` refuse a section or a relocation, and
/// [`LinkError::Record`] when full debug info is asked for and the
/// record's is malformed.
pub(crate) fn write(
    product: &mut ObjectProduct,
    record: &CodeRecord,
    funcs: &[FuncId],
    level: DebugInfo,
) -> Result<(), LinkError> {
    let Some(source) = record.source.as_deref() else {
        return Ok(());
    };
    if record.functions.iter().all(|f| f.positions.is_empty()) {
        return Ok(());
    }
    if funcs.len() != record.functions.len() {
        return Err(dwarf_error("functions missing from the object"));
    }
    let mut placed = Vec::with_capacity(record.functions.len());
    for &id in funcs {
        let symbol = product
            .functions
            .get(id)
            .and_then(|f| f.as_ref())
            .map(|&(symbol, _)| symbol)
            .ok_or_else(|| dwarf_error("a function missing from the object"))?;
        let (symbol, offset) = product
            .object
            .symbol_section_and_offset(symbol)
            .ok_or_else(|| dwarf_error("a function without a section"))?;
        placed.push(Placed { symbol, offset });
    }
    let object = &mut product.object;
    // Replay writes x86-64 and aarch64 objects only, both little-endian
    // (`object::check_target`, D-936).
    let endian = RunTimeEndian::Little;
    let full = match level {
        DebugInfo::Lines => None,
        DebugInfo::Full => Some(Full {
            frame: frame_register(object.architecture()),
        }),
    };
    let mut dwarf = DwarfUnit::new(ENCODING);
    let starts: Vec<Option<Start>> = (0..record.functions.len())
        .map(|k| {
            Some(Start(Address::Symbol {
                symbol: k,
                addend: 0,
            }))
        })
        .collect();
    // A data object is numbered after the functions, by its symbol.
    let data = |symbol: u32| {
        let symbol = usize::try_from(symbol).ok()?;
        Some(Address::Symbol {
            symbol: record.functions.len().checked_add(symbol)?,
            addend: 0,
        })
    };
    fill_unit(
        &mut dwarf.unit,
        &mut dwarf.strings,
        record,
        source,
        full,
        &starts,
        (&data, pointer(record)),
    )?;
    let relocate_offsets = object.format() == BinaryFormat::Elf;
    let mut sections = Sections::new(RelocWriter::new(endian, relocate_offsets));
    dwarf.write(&mut sections).map_err(gimli_error)?;
    add_sections(object, &mut sections, record, &placed)
}

/// The DWARF of every unit: version 4 in the 32-bit format (D-1172).
const ENCODING: Encoding = Encoding {
    format: Format::Dwarf32,
    version: 4,
    address_size: 8,
};

/// Where a function's code starts: a symbol to relocate against in an
/// object, its number in `record.functions`, or an address in a linked
/// executable.
#[derive(Clone, Copy, Debug)]
struct Start(Address);

impl Start {
    /// The address `offset` bytes into the function's code.
    fn at(self, offset: u64) -> Address {
        match self.0 {
            Address::Constant(address) => Address::Constant(address.saturating_add(offset)),
            Address::Symbol { symbol, addend } => Address::Symbol {
                symbol,
                addend: addend.saturating_add(i64::try_from(offset).unwrap_or(i64::MAX)),
            },
        }
    }
}

/// A record of a linked executable, for [`linked`].
#[derive(Debug)]
pub(crate) struct LinkedRecord<'a> {
    pub record: &'a CodeRecord,
    /// The address of each of `record.functions` in the executable, and
    /// `None` for a function that the linker dropped.
    pub addresses: Vec<Option<u64>>,
    /// The address of each data object there, by its symbol's index. A
    /// variable in one that is missing has no place.
    pub data: BTreeMap<u32, u64>,
    /// What [`pointer()`] gives for the record as its object has it.
    pub pointer: Option<Pointer>,
}

/// A word of a record's data that holds the address of a place in it: the
/// loader writes it, so a debugger's expression learns from it how far the
/// executable lies from the addresses that the linker gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pointer {
    /// The symbol of the data object with the word, and the word's offset.
    symbol: u32,
    offset: u64,
    /// The symbol whose address it holds, and the addend.
    target: u32,
    addend: u64,
}

/// The first pointer into itself that the module record of `record` has,
/// that to its strings. The program's image names every module record, so no
/// linker drops it. `record` is as `crate::gc` leaves it, which moves the
/// strings.
pub(crate) fn pointer(record: &CodeRecord) -> Option<Pointer> {
    record.data.iter().find_map(|data| {
        let symbol = record.symbol_at(data.symbol)?;
        if !symbol.name.starts_with("cb$mod$") {
            return None;
        }
        let word = data.relocs.iter().find(|r| r.symbol == data.symbol)?;
        Some(Pointer {
            symbol: data.symbol,
            offset: u64::from(word.offset),
            target: word.symbol,
            addend: u64::try_from(word.addend).ok()?,
        })
    })
}

/// The DWARF of a whole program at its linked addresses (D-2923): one
/// compile unit for each of `records` that has a source, rows and code in
/// the executable, as [`write()`] writes it into the record's object, and
/// one string table. A function that the linker dropped has no entry, no
/// row and no range. `.debug_aranges` gives each unit's code again, since
/// `lldb` finds the unit of an address in a `.dSYM` there alone (D-2927).
/// Each section comes with its `.debug_*` name.
///
/// # Errors
///
/// [`LinkError::Object`] if a record and its addresses differ in length or
/// `gimli` refuses a section, and [`LinkError::Record`] when full debug
/// info is asked for and a record's is malformed.
pub(crate) fn linked(
    records: &[LinkedRecord<'_>],
    level: DebugInfo,
    arch: object::Architecture,
) -> Result<Vec<(&'static str, Vec<u8>)>, LinkError> {
    let full = match level {
        DebugInfo::Lines => None,
        DebugInfo::Full => Some(Full {
            frame: frame_register(arch),
        }),
    };
    let mut dwarf = Dwarf::new();
    // The code of each unit, in the units' order: addresses and lengths.
    let mut code: Vec<Vec<(u64, u64)>> = Vec::new();
    for LinkedRecord {
        record,
        addresses,
        data,
        pointer,
    } in records
    {
        let Some(source) = record.source.as_deref() else {
            continue;
        };
        if addresses.len() != record.functions.len() {
            return Err(dwarf_error("functions missing from the executable"));
        }
        let has_rows = record
            .functions
            .iter()
            .zip(addresses)
            .any(|(function, address)| address.is_some() && !function.positions.is_empty());
        if !has_rows {
            continue;
        }
        let starts: Vec<Option<Start>> = addresses
            .iter()
            .map(|address| address.map(|a| Start(Address::Constant(a))))
            .collect();
        let mut ranges = Vec::with_capacity(addresses.len());
        for (function, address) in record.functions.iter().zip(addresses) {
            if let Some(address) = *address
                && !function.bytes.is_empty()
            {
                let len = u64::try_from(function.bytes.len())
                    .map_err(|_| dwarf_error("a function past 64 bits"))?;
                ranges.push((address, len));
            }
        }
        code.push(ranges);
        let id = dwarf.units.add(Unit::new(ENCODING, LineProgram::none()));
        fill_unit(
            dwarf.units.get_mut(id),
            &mut dwarf.strings,
            record,
            source,
            full,
            &starts,
            (
                &|symbol| data.get(&symbol).copied().map(Address::Constant),
                *pointer,
            ),
        )?;
    }
    let mut sections = Sections::new(EndianVec::new(RunTimeEndian::Little));
    dwarf.write(&mut sections).map_err(gimli_error)?;
    let mut out = Vec::new();
    sections.for_each(|id, w| {
        if !w.slice().is_empty() {
            out.push((id.name(), w.slice().to_vec()));
        }
        Ok::<(), LinkError>(())
    })?;
    if !code.is_empty() {
        let info = out
            .iter()
            .find(|(name, _)| *name == SectionId::DebugInfo.name())
            .map_or(&[][..], |(_, bytes)| bytes);
        let aranges = address_ranges(info, &code)?;
        out.push((SectionId::DebugAranges.name(), aranges));
    }
    Ok(out)
}

/// The section `.debug_aranges` (DWARF 4, §6.1.2), which `gimli` does not
/// write: for each unit of `.debug_info`, `info`, the addresses and lengths
/// of its functions in `code`, which holds one list per unit, in order.
fn address_ranges(info: &[u8], code: &[Vec<(u64, u64)>]) -> Result<Vec<u8>, LinkError> {
    let bad = || dwarf_error("units that differ from their code");
    let mut out = Vec::new();
    let mut unit = 0_usize;
    for ranges in code {
        // A set: its length after this field, version 2, the unit's offset,
        // eight bytes per address and none per segment, four of padding up
        // to a multiple of a pair's size, the pairs, and a pair of zeros.
        let len = ranges
            .len()
            .checked_add(1)
            .and_then(|pairs| pairs.checked_mul(16))
            .and_then(|pairs| pairs.checked_add(12))
            .and_then(|len| u32::try_from(len).ok())
            .ok_or_else(bad)?;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&u32::try_from(unit).map_err(|_| bad())?.to_le_bytes());
        out.extend_from_slice(&[8, 0, 0, 0, 0, 0]);
        for &(address, len) in ranges.iter().chain([&(0, 0)]) {
            out.extend_from_slice(&address.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
        }
        // A unit starts with its length after this field (`ENCODING`).
        let field = info.get(unit..).and_then(<[u8]>::first_chunk::<4>);
        let after = usize::try_from(u32::from_le_bytes(*field.ok_or_else(bad)?));
        unit = unit
            .checked_add(4)
            .and_then(|start| start.checked_add(after.ok()?))
            .ok_or_else(bad)?;
    }
    if unit == info.len() {
        Ok(out)
    } else {
        Err(bad())
    }
}

/// Fills `unit` with the compile unit of `record`, its line program and
/// its subprograms, with full debug info's inlined calls and variables
/// when `full` is set (D-2645). `starts[k]` is where
/// `record.functions[k]` lies; a function without one is left out. `data`
/// is where the data object of a symbol does, and a word of the program that
/// a constant's place reads (D-3261).
///
/// # Errors
///
/// [`LinkError::Record`] when the record's debug info is malformed.
fn fill_unit(
    unit: &mut Unit,
    strings: &mut StringTable,
    record: &CodeRecord,
    source: &str,
    full: Option<Full>,
    starts: &[Option<Start>],
    (data, pointer): (&dyn Fn(u32) -> Option<Address>, Option<Pointer>),
) -> Result<(), LinkError> {
    let (program, file, ranges) = line_program(record, source, starts);
    unit.line_program = program;
    let range_list = unit.ranges.add(RangeList(ranges));
    let placed: Vec<(&RecordFunction, Start)> = record
        .functions
        .iter()
        .zip(starts)
        .filter_map(|(function, start)| Some((function, (*start)?)))
        .collect();
    let names: Vec<gimli::write::StringId> = placed
        .iter()
        .map(|(function, _)| {
            let name = record
                .symbol_at(function.symbol)
                .map_or_else(Vec::new, |s| s.name.as_bytes().to_vec());
            strings.add(name)
        })
        .collect();
    let source_name = strings.add(source.as_bytes().to_vec());
    let producer = strings.add(PRODUCER.as_bytes().to_vec());
    let root = unit.root();
    let cu = unit.get_mut(root);
    cu.set(gimli::DW_AT_name, AttributeValue::StringRef(source_name));
    cu.set(gimli::DW_AT_producer, AttributeValue::StringRef(producer));
    cu.set(
        gimli::DW_AT_language,
        // D-2648: C, whose variables lldb and gdb inspect; DWARF has no
        // code for Cheby, and lldb inspects none under a user code.
        AttributeValue::Language(gimli::DW_LANG_C99),
    );
    cu.set(gimli::DW_AT_stmt_list, AttributeValue::LineProgramRef);
    cu.set(
        gimli::DW_AT_low_pc,
        AttributeValue::Address(Address::Constant(0)),
    );
    cu.set(
        gimli::DW_AT_ranges,
        AttributeValue::RangeListRef(range_list),
    );
    let mut subprograms = Vec::with_capacity(placed.len());
    for (&(function, start), name) in placed.iter().zip(names) {
        let id = unit.add(root, gimli::DW_TAG_subprogram);
        subprograms.push(id);
        let len = u64::try_from(function.bytes.len()).unwrap_or(u64::MAX);
        let entry = unit.get_mut(id);
        entry.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
        entry.set(gimli::DW_AT_low_pc, AttributeValue::Address(start.at(0)));
        // D-2649: the end as an address too, so the code of a function
        // that the linker drops is an empty range at its tombstone.
        entry.set(gimli::DW_AT_high_pc, AttributeValue::Address(start.at(len)));
    }
    if let Some(full) = full {
        let debug = record.function_debug()?;
        let debug = debug.iter().zip(starts).filter(|(_, s)| s.is_some());
        let mut cx = FullCx {
            unit,
            strings,
            source,
            file,
            frame: full.frame,
            data,
            moved: pointer.and_then(|pointer| {
                let word = Start(data(pointer.symbol)?).at(pointer.offset);
                Some((word, Start(data(pointer.target)?).at(pointer.addend)))
            }),
            types: Vec::new(),
            origins: Vec::new(),
        };
        for ((&(function, start), &subprogram), (debug, _)) in
            placed.iter().zip(&subprograms).zip(debug)
        {
            cx.vars(start, subprogram, debug);
            let len = u32::try_from(function.bytes.len()).unwrap_or(u32::MAX);
            cx.inlined(start, subprogram, debug, len);
        }
    }
    Ok(())
}

/// The line program of `record`, whose source `source` is its file `FileId`,
/// with a sequence per function with rows, and the code range of each
/// function (D-1172), of those that have a place in `starts`.
fn line_program(
    record: &CodeRecord,
    source: &str,
    starts: &[Option<Start>],
) -> (LineProgram, FileId, Vec<Range>) {
    let (dir, name) = match source.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, source),
    };
    // Version 4 leaves directory 0, the compilation directory, out of the
    // header, and the unit has no `DW_AT_comp_dir`: "." is never written.
    let mut program = LineProgram::new(
        ENCODING,
        LineEncoding::default(),
        LineString::String(b".".to_vec()),
        None,
        LineString::String(name.as_bytes().to_vec()),
        None,
    );
    let directory = match dir {
        Some(dir) => program.add_directory(LineString::String(dir.as_bytes().to_vec())),
        None => program.default_directory(),
    };
    let file = program.add_file(
        LineString::String(name.as_bytes().to_vec()),
        directory,
        None,
    );
    let mut ranges = Vec::with_capacity(record.functions.len());
    for (function, start) in record.functions.iter().zip(starts) {
        let Some(start) = start else {
            continue;
        };
        let len = u64::try_from(function.bytes.len()).unwrap_or(u64::MAX);
        ranges.push(Range::StartLength {
            begin: start.at(0),
            length: len,
        });
        if function.positions.is_empty() {
            continue;
        }
        program.begin_sequence(Some(start.at(0)));
        for row in &function.positions {
            let at = program.row();
            at.address_offset = u64::from(row.offset);
            at.file = file;
            at.line = u64::from(row.line);
            at.column = u64::from(row.column);
            program.generate_row();
        }
        program.end_sequence(len);
    }
    (program, file, ranges)
}

/// How much DWARF a replayed object gets (D-2645): line tables, which
/// every object has (D-938), or full debug info, which a build asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebugInfo {
    /// Line tables and one subprogram per function.
    #[default]
    Lines,
    /// Line tables, the inlined calls of release code and the variables
    /// of debug code with their types (D-2481, D-2645, D-2646).
    Full,
}

/// What full debug info needs to know of the target.
#[derive(Clone, Copy, Debug)]
struct Full {
    /// The frame pointer's DWARF register, which a variable on the stack
    /// is found from; `None` on an architecture replay does not write.
    frame: Option<Register>,
}

/// The frame pointer's DWARF register on `arch`: `rbp` on x86-64 and
/// `x29` on aarch64, which Cranelift's frames keep (D-913). It points 16
/// bytes below the canonical frame address on both, below the saved
/// frame pointer and the return address.
fn frame_register(arch: object::Architecture) -> Option<Register> {
    if arch == object::Architecture::X86_64 {
        Some(Register(6))
    } else if arch == object::Architecture::Aarch64 {
        Some(Register(29))
    } else {
        None
    }
}

/// The distance from the frame pointer up to the canonical frame address
/// ([`frame_register`]).
pub(crate) const FRAME_TO_CFA: i64 = 16;

/// The full debug info of one unit as it is written (D-2645, D-2646).
struct FullCx<'a> {
    unit: &'a mut Unit,
    strings: &'a mut StringTable,
    /// The unit's source, the line program's file `file`.
    source: &'a str,
    file: FileId,
    frame: Option<Register>,
    /// The address of the data object of a symbol of the record.
    data: &'a dyn Fn(u32) -> Option<Address>,
    /// The address of a word of the program, and the address that the word
    /// holds, both as the linker gave them.
    moved: Option<(Address, Address)>,
    /// The type entries made so far, by name.
    types: Vec<(String, Option<Repr>, UnitEntryId)>,
    /// The abstract subprogram of each inlined function, by name.
    origins: Vec<(String, UnitEntryId)>,
}

impl FullCx<'_> {
    /// The variables of the function at `start` under its `subprogram`
    /// (D-2646): a `DW_TAG_formal_parameter` or `DW_TAG_variable` each,
    /// with its name, its type and, where code generation kept it
    /// somewhere or it is a constant, a location list. A variable that lives
    /// nowhere has no location, which a debugger shows as optimized out.
    fn vars(&mut self, start: Start, subprogram: UnitEntryId, debug: &FunctionDebug) {
        if debug.vars.is_empty() {
            return;
        }
        if let Some(frame) = self.frame {
            let mut base = Expression::new();
            base.op_reg(frame);
            self.unit
                .get_mut(subprogram)
                .set(gimli::DW_AT_frame_base, AttributeValue::Exprloc(base));
        }
        for var in &debug.vars {
            let ty = self.var_type(var);
            let name = self.strings.add(var.name.as_bytes().to_vec());
            let mut locations = Vec::with_capacity(var.ranges.len());
            for range in &var.ranges {
                let mut data = Expression::new();
                match range.loc {
                    VarLoc::Reg(reg) => data.op_reg(Register(reg)),
                    VarLoc::Frame(offset) => {
                        if self.frame.is_none() {
                            continue;
                        }
                        data.op_fbreg(offset.saturating_add(FRAME_TO_CFA));
                    }
                    VarLoc::Const(bits) => constant(&mut data, var.repr, bits),
                    VarLoc::Object(symbol) => {
                        let Some(address) = (self.data)(symbol) else {
                            continue;
                        };
                        self.address_of(&mut data, address);
                    }
                    VarLoc::Word(symbol) => {
                        let Some(address) = (self.data)(symbol) else {
                            continue;
                        };
                        data.op_addr(address);
                    }
                }
                locations.push(Location::StartEnd {
                    begin: start.at(u64::from(range.start)),
                    end: start.at(u64::from(range.end)),
                    data,
                });
            }
            let location =
                (!locations.is_empty()).then(|| self.unit.locations.add(LocationList(locations)));
            let tag = if var.param {
                gimli::DW_TAG_formal_parameter
            } else {
                gimli::DW_TAG_variable
            };
            let id = self.unit.add(subprogram, tag);
            let entry = self.unit.get_mut(id);
            entry.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
            entry.set(gimli::DW_AT_type, AttributeValue::UnitRef(ty));
            if let Some(location) = location {
                entry.set(
                    gimli::DW_AT_location,
                    AttributeValue::LocationListRef(location),
                );
            }
        }
    }

    /// The value of a variable that is the address `object` (D-3261). LLDB
    /// moves an address with the executable only where it reads memory, so
    /// the value is what a word of the program holds, plus the distance from
    /// the place that the word names to `object`. GDB moves both ends of
    /// the distance, which leaves it as it is. A record without such a word
    /// has the plain address, which GDB alone understands.
    fn address_of(&self, data: &mut Expression, object: Address) {
        if let Some((word, holds)) = self.moved {
            data.op_addr(word);
            data.op_deref();
            data.op_addr(object);
            data.op(gimli::DW_OP_plus);
            data.op_addr(holds);
            data.op(gimli::DW_OP_minus);
        } else {
            data.op_addr(object);
        }
        data.op(gimli::DW_OP_stack_value);
    }

    /// The type entry of `var` (D-2646): a `DW_TAG_typedef` named by the
    /// variable's Cheby type, `Int`, `List<Int>` or a refined alias, of the
    /// C base type of its representation ([`base_type`]), or of the typedef
    /// between the two that the formatters know ([`shown_as`], D-3217).
    /// Debuggers show
    /// the typedef's name, which a C base type of their own would replace.
    fn var_type(&mut self, var: &RecordVar) -> UnitEntryId {
        let (base, encoding, size) = base_type(var.repr);
        let base_id = self.named((base, None), |cx| {
            let root = cx.unit.root();
            let id = cx.unit.add(root, gimli::DW_TAG_base_type);
            let name = cx.strings.add(base.as_bytes().to_vec());
            let entry = cx.unit.get_mut(id);
            entry.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
            entry.set(gimli::DW_AT_encoding, AttributeValue::Encoding(encoding));
            entry.set(gimli::DW_AT_byte_size, AttributeValue::Data1(size));
            id
        });
        let shown = shown_as(var.repr);
        let below = shown.map_or(base_id, |name| self.typedef(name, var.repr, base_id));
        if var.ty == base || shown == Some(&*var.ty) {
            return below;
        }
        self.typedef(&var.ty, var.repr, below)
    }

    /// The typedef `name` of `of`, for values of representation `repr`: one
    /// type may be held in two ways in a unit, an `Int` as a number and as a
    /// uniform word.
    fn typedef(&mut self, name: &str, repr: Repr, of: UnitEntryId) -> UnitEntryId {
        self.named((name, Some(repr)), |cx| {
            let root = cx.unit.root();
            let id = cx.unit.add(root, gimli::DW_TAG_typedef);
            let name = cx.strings.add(name.as_bytes().to_vec());
            let entry = cx.unit.get_mut(id);
            entry.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
            entry.set(gimli::DW_AT_type, AttributeValue::UnitRef(of));
            id
        })
    }

    /// The type entry of `key`, a name and, for a typedef, the
    /// representation, made by `make` the first time.
    fn named(
        &mut self,
        key: (&str, Option<Repr>),
        make: impl FnOnce(&mut Self) -> UnitEntryId,
    ) -> UnitEntryId {
        let (name, repr) = key;
        let known = self.types.iter().find(|(n, r, _)| n == name && *r == repr);
        if let Some(&(_, _, id)) = known {
            return id;
        }
        let id = make(self);
        self.types.push((name.to_owned(), repr, id));
        id
    }

    /// The inlined calls of the function at `function`, of `len` bytes,
    /// under its `subprogram` (D-2647): a `DW_TAG_inlined_subroutine` per
    /// inline scope, nested as the calls were, with the code of the scope
    /// and of the scopes inside it, its abstract origin, and the call's
    /// location when it has one. A scope left with no code has no entry.
    fn inlined(
        &mut self,
        function: Start,
        subprogram: UnitEntryId,
        debug: &FunctionDebug,
        len: u32,
    ) {
        if debug.scopes.is_empty() {
            return;
        }
        let ranges = scope_ranges(debug, len);
        let mut entries: Vec<Option<UnitEntryId>> = Vec::with_capacity(debug.scopes.len());
        for (scope, code) in debug.scopes.iter().zip(&ranges) {
            let parent = match scope.parent.checked_sub(1) {
                None => Some(subprogram),
                Some(p) => usize::try_from(p)
                    .ok()
                    .and_then(|p| entries.get(p))
                    .copied()
                    .flatten(),
            };
            let (Some(parent), false) = (parent, code.is_empty()) else {
                entries.push(None);
                continue;
            };
            let origin = self.origin(&scope.name);
            let id = self.unit.add(parent, gimli::DW_TAG_inlined_subroutine);
            entries.push(Some(id));
            let list = (code.len() > 1).then(|| {
                let ranges = code
                    .iter()
                    .map(|&(start, end)| Range::StartLength {
                        begin: function.at(u64::from(start)),
                        length: u64::from(end.saturating_sub(start)),
                    })
                    .collect();
                self.unit.ranges.add(RangeList(ranges))
            });
            let call = scope.call.as_deref().and_then(|c| self.call_site(c));
            let entry = self.unit.get_mut(id);
            entry.set(
                gimli::DW_AT_abstract_origin,
                AttributeValue::UnitRef(origin),
            );
            match (list, code.first()) {
                (Some(list), _) => {
                    entry.set(gimli::DW_AT_ranges, AttributeValue::RangeListRef(list));
                }
                (None, Some(&(start, end))) => {
                    entry.set(
                        gimli::DW_AT_low_pc,
                        AttributeValue::Address(function.at(u64::from(start))),
                    );
                    entry.set(
                        gimli::DW_AT_high_pc,
                        AttributeValue::Address(function.at(u64::from(end))),
                    );
                }
                (None, None) => {}
            }
            if let Some((file, line, column)) = call {
                entry.set(
                    gimli::DW_AT_call_file,
                    AttributeValue::FileIndex(Some(file)),
                );
                entry.set(gimli::DW_AT_call_line, AttributeValue::Udata(line));
                entry.set(gimli::DW_AT_call_column, AttributeValue::Udata(column));
            }
        }
    }

    /// The abstract subprogram of the inlined function `name`, a child of
    /// the unit with `DW_AT_inline`, made on first use.
    fn origin(&mut self, name: &str) -> UnitEntryId {
        if let Some(&(_, id)) = self.origins.iter().find(|(n, _)| n == name) {
            return id;
        }
        let root = self.unit.root();
        let id = self.unit.add(root, gimli::DW_TAG_subprogram);
        let text = self.strings.add(name.as_bytes().to_vec());
        let entry = self.unit.get_mut(id);
        entry.set(gimli::DW_AT_name, AttributeValue::StringRef(text));
        entry.set(
            gimli::DW_AT_inline,
            AttributeValue::Inline(gimli::DW_INL_inlined),
        );
        self.origins.push((name.to_owned(), id));
        id
    }

    /// The file, line and column of a call's location, `path:line:column`
    /// (D-856): the unit's own file, or another one that the line program
    /// lists for it; `None` for a location that is not of that form or
    /// whose path is not a diagnostic path.
    fn call_site(&mut self, call: &str) -> Option<(FileId, u64, u64)> {
        let mut parts = call.rsplitn(3, ':');
        let column: u64 = parts.next()?.parse().ok()?;
        let line: u64 = parts.next()?.parse().ok()?;
        let path = parts.next()?;
        if path == self.source {
            return Some((self.file, line, column));
        }
        if !cheby_codegen_clif::record::is_diagnostic_path(path) {
            return None;
        }
        let program = &mut self.unit.line_program;
        let (dir, name) = match path.rsplit_once('/') {
            Some((dir, name)) => (Some(dir), name),
            None => (None, path),
        };
        let directory = match dir {
            Some(dir) => program.add_directory(LineString::String(dir.as_bytes().to_vec())),
            None => program.default_directory(),
        };
        let file = program.add_file(
            LineString::String(name.as_bytes().to_vec()),
            directory,
            None,
        );
        Some((file, line, column))
    }
}

/// The value of a variable of representation `repr` that is a constant of
/// the bits `bits` (D-3227), as LLVM writes one: a number on DWARF's stack,
/// or the bytes of a float, which has none there.
fn constant(data: &mut Expression, repr: Repr, bits: u64) {
    match repr {
        Repr::Float => data.op_implicit_value(Box::new(bits.to_le_bytes())),
        Repr::F32 => {
            let bytes = bits.to_le_bytes();
            data.op_implicit_value(bytes.first_chunk::<4>().map_or(&[][..], |b| b).into());
        }
        Repr::Int | Repr::I8 | Repr::I16 | Repr::I32 | Repr::I64 => {
            data.op_consts(bits.cast_signed());
            data.op(gimli::DW_OP_stack_value);
        }
        Repr::Bool | Repr::U8 | Repr::U16 | Repr::U32 | Repr::U64 | Repr::Value => {
            data.op_constu(bits);
            data.op(gimli::DW_OP_stack_value);
        }
    }
}

/// The C base type of a variable of representation `repr` (D-2646,
/// D-2648): its name, encoding and size in bytes on the 64-bit targets
/// that carry DWARF. A uniform word, a tagged integer or a pointer to an
/// object (D-273), is an `unsigned long` that only a formatter reads.
const fn base_type(repr: Repr) -> (&'static str, gimli::DwAte, u8) {
    match repr {
        Repr::Value | Repr::U64 => ("unsigned long", gimli::DW_ATE_unsigned, 8),
        Repr::Int | Repr::I64 => ("long", gimli::DW_ATE_signed, 8),
        Repr::Float => ("double", gimli::DW_ATE_float, 8),
        Repr::Bool => ("_Bool", gimli::DW_ATE_boolean, 1),
        Repr::I8 => ("signed char", gimli::DW_ATE_signed_char, 1),
        Repr::I16 => ("short", gimli::DW_ATE_signed, 2),
        Repr::I32 => ("int", gimli::DW_ATE_signed, 4),
        Repr::U8 => ("unsigned char", gimli::DW_ATE_unsigned_char, 1),
        Repr::U16 => ("unsigned short", gimli::DW_ATE_unsigned, 2),
        Repr::U32 => ("unsigned int", gimli::DW_ATE_unsigned, 4),
        Repr::F32 => ("float", gimli::DW_ATE_float, 4),
    }
}

/// The typedef by which the formatters of [`crate::debuggers`] know a value
/// of representation `repr` whatever its Cheby type is (D-3217): that of a
/// uniform word, and those of the numbers whose text in C is not Cheby's.
const fn shown_as(repr: Repr) -> Option<&'static str> {
    match repr {
        Repr::Value => Some(crate::debuggers::VALUE),
        Repr::Float => Some("Float"),
        Repr::F32 => Some("F32"),
        Repr::Bool => Some("Bool"),
        Repr::Int
        | Repr::I8
        | Repr::I16
        | Repr::I32
        | Repr::I64
        | Repr::U8
        | Repr::U16
        | Repr::U32
        | Repr::U64 => None,
    }
}

/// The code of each inline scope of a function of `len` bytes, by scope:
/// the code whose scope is it or one inside it, as sorted ranges apart,
/// adjacent ones joined.
pub(crate) fn scope_ranges(debug: &FunctionDebug, len: u32) -> Vec<Vec<(u32, u32)>> {
    let mut ranges: Vec<Vec<(u32, u32)>> = vec![Vec::new(); debug.scopes.len()];
    let mut start = 0_u32;
    let mut scope = 0_u32;
    for &(offset, next) in debug.scope_rows.iter().chain(std::iter::once(&(len, 0))) {
        let end = offset.min(len);
        let mut s = scope;
        // Each scope after its parent: the walk up ends.
        while let Some(index) = s.checked_sub(1).and_then(|i| usize::try_from(i).ok()) {
            if start < end
                && let Some(list) = ranges.get_mut(index)
            {
                match list.last_mut() {
                    Some(last) if last.1 == start => last.1 = end,
                    _ => list.push((start, end)),
                }
            }
            s = debug.scopes.get(index).map_or(0, |scope| scope.parent);
        }
        (start, scope) = (end, next);
    }
    ranges
}

/// Adds the non-empty sections of `sections` to `object` with their
/// relocations: an address against its function's placement or its data
/// object's, an offset (ELF only) against the target section's symbol.
fn add_sections(
    object: &mut Object<'static>,
    sections: &mut Sections<RelocWriter>,
    record: &CodeRecord,
    placed: &[Placed],
) -> Result<(), LinkError> {
    let segment = object.segment_name(StandardSegment::Debug).to_vec();
    let macho = object.format() == BinaryFormat::MachO;
    // First every section, so an offset can name any of them.
    let mut ids: Vec<(SectionId, object::write::SectionId)> = Vec::new();
    sections.for_each(|id, w| {
        if !w.out.slice().is_empty() {
            let name = if macho {
                id.name().replacen('.', "__", 1)
            } else {
                id.name().to_owned()
            };
            let section =
                object.add_section(segment.clone(), name.into_bytes(), SectionKind::Debug);
            object.set_section_data(section, w.out.slice().to_vec(), 1);
            ids.push((id, section));
        }
        Ok::<(), LinkError>(())
    })?;
    let section_of = |id: SectionId| ids.iter().find(|(g, _)| *g == id).map(|&(_, s)| s);
    let mut relocs = Vec::new();
    sections.for_each(|id, w| {
        if let Some(section) = section_of(id) {
            relocs.extend(w.relocs.iter().map(|r| (section, r.clone())));
        }
        Ok::<(), LinkError>(())
    })?;
    for (section, reloc) in relocs {
        let (symbol, addend) = match reloc.target {
            Target::Symbol(k) => {
                let place = match k.checked_sub(placed.len()) {
                    None => placed
                        .get(k)
                        .copied()
                        .ok_or_else(|| dwarf_error("an address of an unknown function"))?,
                    Some(symbol) => data_place(object, record, symbol)?,
                };
                let base = i64::try_from(place.offset)
                    .map_err(|_| dwarf_error("an offset out of range"))?;
                (place.symbol, base.saturating_add(reloc.addend))
            }
            Target::Section(target) => {
                let target = section_of(target)
                    .ok_or_else(|| dwarf_error("an offset into an empty section"))?;
                (object.section_symbol(target), reloc.addend)
            }
        };
        object
            .add_relocation(
                section,
                Relocation {
                    offset: reloc.offset,
                    symbol,
                    addend,
                    flags: RelocationFlags::Generic {
                        kind: RelocationKind::Absolute,
                        encoding: RelocationEncoding::Generic,
                        size: reloc.size.saturating_mul(8),
                    },
                },
            )
            .map_err(|e| dwarf_error(&e.to_string()))?;
    }
    Ok(())
}

/// Where the data object of the symbol `symbol` of `record` lies in
/// `object`: in its section, or at the symbol itself for one of another
/// object.
fn data_place(
    object: &mut Object<'static>,
    record: &CodeRecord,
    symbol: usize,
) -> Result<Placed, LinkError> {
    let id = record
        .symbols
        .get(symbol)
        .and_then(|s| object.symbol_id(s.name.as_bytes()))
        .ok_or_else(|| dwarf_error("an address of an unknown object"))?;
    let place = object.symbol_section_and_offset(id);
    let (symbol, offset) = place.unwrap_or((id, 0));
    Ok(Placed { symbol, offset })
}

/// What a relocation in a DWARF section points at.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// The start of `record.functions[k]`, or past them of the data object
    /// of a symbol of the record, by its index.
    Symbol(usize),
    /// The start of a DWARF section.
    Section(SectionId),
}

/// A relocation a DWARF section needs.
#[derive(Clone, Debug)]
struct DebugReloc {
    offset: u64,
    size: u8,
    target: Target,
    addend: i64,
}

/// A `gimli` writer that records the relocations of addresses and, when
/// `relocate_offsets`, of offsets into other sections.
#[derive(Clone, Debug)]
struct RelocWriter {
    out: EndianVec<RunTimeEndian>,
    relocs: Vec<DebugReloc>,
    relocate_offsets: bool,
}

impl RelocWriter {
    fn new(endian: RunTimeEndian, relocate_offsets: bool) -> Self {
        Self {
            out: EndianVec::new(endian),
            relocs: Vec::new(),
            relocate_offsets,
        }
    }

    fn here(&self) -> u64 {
        u64::try_from(self.out.len()).unwrap_or(u64::MAX)
    }
}

impl Writer for RelocWriter {
    type Endian = RunTimeEndian;

    fn endian(&self) -> Self::Endian {
        self.out.endian()
    }

    fn len(&self) -> usize {
        self.out.len()
    }

    fn write(&mut self, bytes: &[u8]) -> gimli::write::Result<()> {
        self.out.write(bytes)
    }

    fn write_at(&mut self, offset: usize, bytes: &[u8]) -> gimli::write::Result<()> {
        self.out.write_at(offset, bytes)
    }

    fn write_address(&mut self, address: Address, size: u8) -> gimli::write::Result<()> {
        match address {
            Address::Constant(value) => self.write_udata(value, size),
            Address::Symbol { symbol, addend } => {
                self.relocs.push(DebugReloc {
                    offset: self.here(),
                    size,
                    target: Target::Symbol(symbol),
                    addend,
                });
                self.write_udata(0, size)
            }
        }
    }

    fn write_offset(
        &mut self,
        val: usize,
        section: SectionId,
        size: u8,
    ) -> gimli::write::Result<()> {
        let value = u64::try_from(val).map_err(|_| gimli::write::Error::OffsetOutOfBounds)?;
        if !self.relocate_offsets {
            return self.write_udata(value, size);
        }
        self.relocs.push(DebugReloc {
            offset: self.here(),
            size,
            target: Target::Section(section),
            addend: i64::try_from(value).map_err(|_| gimli::write::Error::OffsetOutOfBounds)?,
        });
        self.write_udata(0, size)
    }

    fn write_offset_at(
        &mut self,
        offset: usize,
        val: usize,
        section: SectionId,
        size: u8,
    ) -> gimli::write::Result<()> {
        let value = u64::try_from(val).map_err(|_| gimli::write::Error::OffsetOutOfBounds)?;
        if !self.relocate_offsets {
            return self.write_udata_at(offset, value, size);
        }
        self.relocs.push(DebugReloc {
            offset: u64::try_from(offset).map_err(|_| gimli::write::Error::OffsetOutOfBounds)?,
            size,
            target: Target::Section(section),
            addend: i64::try_from(value).map_err(|_| gimli::write::Error::OffsetOutOfBounds)?,
        });
        self.write_udata_at(offset, 0, size)
    }
}

fn dwarf_error(what: &str) -> LinkError {
    LinkError::Object(format!("DWARF line tables (D-938): {what}"))
}

fn gimli_error(error: gimli::write::Error) -> LinkError {
    dwarf_error(&error.to_string())
}
