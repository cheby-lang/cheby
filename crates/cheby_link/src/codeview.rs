//! `CodeView` in the COFF objects of a link for Windows (D-2480, D-3211),
//! which `lld-link` gathers into the program's PDB: the counterpart of
//! `dwarf.rs`.
//!
//! [`module`] describes the code of one record with positions. Its parts are
//! the contents of sections, which `coff.rs` places:
//!
//! - One `.debug$S` for the module: the names of the object and of the
//!   compiler, and the one file of the record, D-421's diagnostic path. The
//!   path stays relative, and the file has no checksum, since a record does
//!   not hold the source's.
//! - One `.debug$S` for each function, which goes with the function's
//!   section, so the linker drops both or neither: a procedure symbol, named
//!   by the function's symbol, and the function's lines. A row has a line and
//!   no column (D-3212).
//! - One `.debug$T` with the types that the symbols name.
//!
//! With [`DebugInfo::Full`] a function also has its inlined calls (D-2607):
//! an inline site per scope that has code, nested as the calls were, with
//! the lines of the callee's code in its annotations. The function's own
//! lines then name the call where the inlined code lies, as a debugger that
//! reads the sites expects.
//!
//! It has the variables of debug code too (D-2646, D-3215): each a local
//! symbol with a type and, for every stretch of code in which it lives, the
//! register or the place on the stack. An unboxed number has the built-in
//! type of its representation, which every debugger prints. Any other value
//! is a uniform word (D-273): a structure of 8 bytes that has the Cheby
//! type's name and the base [`VALUE`], by which natvis finds it (D-3217).
//!
//! A local symbol has no form for a value that no code keeps, so a variable
//! that is a constant is a static of the function instead (D-3227), whose
//! memory holds the value: the word that the code itself reads, or 8 bytes
//! that `coff.rs` adds beside the function. A static has no ranges, so a
//! debugger also shows it before its `let`. A name that is a constant in one
//! part of the code and something else in another keeps the places of the
//! something else.
//!
//! `CodeView` measures a record in 16 bits, so a name is cut at
//! [`MAX_NAME`] bytes. Everything is little-endian and aligned to 4 bytes.

use std::collections::BTreeMap;

use cheby_codegen_clif::SourceRow;
use cheby_codegen_clif::record::{CodeRecord, FunctionDebug, RecordScope, RecordVar, Repr, VarLoc};
use object::Architecture;

use crate::LinkError;
use crate::debuggers::VALUE;
use crate::dwarf::{DebugInfo, FRAME_TO_CFA, scope_ranges};

/// What starts a `.debug$S` and a `.debug$T`: `CV_SIGNATURE_C13`.
const SIGNATURE: u32 = 4;

/// The most bytes of a name that a symbol or a type keeps. The rest of a
/// record is far below the 256 bytes that are left.
pub(crate) const MAX_NAME: usize = 0xfe00;

/// The kinds of the subsections of `.debug$S`.
const DEBUG_S_SYMBOLS: u32 = 0xf1;
const DEBUG_S_LINES: u32 = 0xf2;
const DEBUG_S_STRINGTABLE: u32 = 0xf3;
const DEBUG_S_FILECHKSMS: u32 = 0xf4;
const DEBUG_S_INLINEELINES: u32 = 0xf6;

/// The kinds of symbols.
const S_END: u16 = 0x0006;
const S_OBJNAME: u16 = 0x1101;
const S_LDATA32: u16 = 0x110c;
const S_GDATA32: u16 = 0x110d;
const S_LPROC32: u16 = 0x110f;
const S_GPROC32: u16 = 0x1110;
const S_COMPILE3: u16 = 0x113c;
const S_LOCAL: u16 = 0x113e;
const S_DEFRANGE_REGISTER: u16 = 0x1141;
const S_DEFRANGE_REGISTER_REL: u16 = 0x1145;
const S_INLINESITE: u16 = 0x114d;
const S_INLINESITE_END: u16 = 0x114e;

/// The kinds of types.
const LF_PROCEDURE: u16 = 0x1008;
const LF_BCLASS: u16 = 0x1400;
const LF_ARGLIST: u16 = 0x1201;
const LF_FIELDLIST: u16 = 0x1203;
const LF_STRUCTURE: u16 = 0x1505;
const LF_MEMBER: u16 = 0x150d;
const LF_FUNC_ID: u16 = 0x1601;

/// The number of the first type of a `.debug$T`: those below are built in.
const FIRST_TYPE: u32 = 0x1000;
/// The built-in type `void`.
const T_VOID: u32 = 0x0003;
/// The built-in type of an unsigned integer of 8 bytes.
const T_UQUAD: u32 = 0x0023;

/// The attributes of a public member or base.
const PUBLIC: u16 = 3;

/// The most bytes of code that one range of a variable covers: its length
/// has 16 bits, and Microsoft's tools and LLVM stop here.
const MAX_RANGE: u32 = 0xf000;

/// The record's one file in [`DEBUG_S_FILECHKSMS`], by its offset.
const FILE: u32 = 0;

/// A line entry's flag: a debugger may stop there.
const STATEMENT: u32 = 1 << 31;
/// The largest line a line entry holds.
const MAX_LINE: u32 = (1 << 24) - 1;

/// The `CodeView` of a module's object.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CodeView {
    /// The module's `.debug$S`.
    pub module: Vec<u8>,
    /// The `.debug$T`.
    pub types: Vec<u8>,
    /// The `.debug$S` of each function of the record, `None` for a function
    /// without code.
    pub functions: Vec<Option<Symbols>>,
}

/// The `.debug$S` of a function.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Symbols {
    pub bytes: Vec<u8>,
    /// Where `bytes` name a place in the function: at `at`, four bytes for
    /// the function's place in its section plus `offset`, and after them two
    /// for the section's number.
    pub places: Vec<Place>,
    /// Where they name the memory of a constant, in the same form.
    pub constants: Vec<Constant>,
}

/// A variable's constant that [`Symbols::bytes`] name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Constant {
    pub at: u32,
    pub memory: Memory,
}

/// The memory that holds a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Memory {
    /// The data object of this symbol of the record.
    Word(u32),
    /// 8 bytes of its own with the address of that data object.
    AddressOf(u32),
    /// 8 bytes of its own with this value.
    Value(u64),
}

/// A place in a function's code that [`Symbols::bytes`] name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub at: u32,
    pub offset: u32,
}

/// The `CodeView` of `record`, whose object is the module `name`'s, or
/// `None` for a record without a source or without rows, as `dwarf.rs` has
/// it.
///
/// # Errors
///
/// [`LinkError::Record`] when full debug info is asked for and the record's
/// is malformed, and [`LinkError::Object`] for a section past 4 GiB.
pub(crate) fn module(
    record: &CodeRecord,
    name: &str,
    level: DebugInfo,
    arch: Architecture,
) -> Result<Option<CodeView>, LinkError> {
    let Some(source) = record.source.as_deref() else {
        return Ok(None);
    };
    if record.functions.iter().all(|f| f.positions.is_empty()) {
        return Ok(None);
    }
    let debug = match level {
        DebugInfo::Lines => vec![FunctionDebug::default(); record.functions.len()],
        DebugInfo::Full => record.function_debug()?,
    };
    let mut types = Types::new()?;
    let mut inlinees = Inlinees::default();
    let mut functions = Vec::with_capacity(record.functions.len());
    for (function, debug) in record.functions.iter().zip(&debug) {
        if function.bytes.is_empty() {
            functions.push(None);
            continue;
        }
        let symbol = record.symbol_at(function.symbol);
        let code = Code {
            name: symbol.map_or("", |s| s.name.as_str()),
            local: symbol
                .is_some_and(|s| s.linkage == cheby_codegen_clif::record::SymbolLinkage::Local),
            len: number(function.bytes.len())?,
            rows: &function.positions,
            debug,
            source,
            arch,
        };
        functions.push(Some(code.symbols(&mut types, &mut inlinees)?));
    }
    let mut out = Buffer::default();
    out.u32(SIGNATURE);
    out.subsection(DEBUG_S_SYMBOLS, |out| {
        out.symbol(S_OBJNAME, |out| {
            out.u32(0);
            out.name(name);
        })?;
        out.symbol(S_COMPILE3, |out| compiler(out, arch))
    })?;
    out.subsection(DEBUG_S_FILECHKSMS, |out| {
        // The path's place in the strings, and a checksum of no bytes and
        // of no kind.
        out.u32(1);
        out.u32(0);
        Ok(())
    })?;
    out.subsection(DEBUG_S_STRINGTABLE, |out| {
        out.0.push(0);
        out.name(source);
        Ok(())
    })?;
    if !inlinees.0.is_empty() {
        out.subsection(DEBUG_S_INLINEELINES, |out| {
            // The form without further files.
            out.u32(0);
            for inlinee in &inlinees.0 {
                out.u32(inlinee.id);
                out.u32(FILE);
                out.u32(inlinee.line);
            }
            Ok(())
        })?;
    }
    Ok(Some(CodeView {
        module: out.0,
        types: types.out.0,
        functions,
    }))
}

/// What [`table`] gives.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TableView {
    /// The `.debug$S`, whose places are the variable's.
    pub symbols: Symbols,
    /// The `.debug$T`.
    pub types: Vec<u8>,
}

/// The `CodeView` of the global variable `name`, an unsigned integer of 8
/// bytes, and of the type [`VALUE`], which natvis names (D-3220).
///
/// # Errors
///
/// [`LinkError::Object`] for a section past 4 GiB.
pub(crate) fn table(name: &str) -> Result<TableView, LinkError> {
    let mut types = Types::new()?;
    types.value()?;
    let mut places = Vec::new();
    let mut out = Buffer::default();
    out.u32(SIGNATURE);
    out.subsection(DEBUG_S_SYMBOLS, |out| {
        out.symbol(S_GDATA32, |out| {
            out.u32(T_UQUAD);
            places.extend(out.place(0));
            out.name(name);
        })
    })?;
    Ok(TableView {
        symbols: Symbols {
            bytes: out.0,
            places,
            constants: Vec::new(),
        },
        types: types.out.0,
    })
}

/// The fields of `S_COMPILE3`: the language C, as in DWARF (D-2648), the
/// processor and `cheby`'s version.
fn compiler(out: &mut Buffer, arch: Architecture) {
    const CV_CFL_C: u32 = 0;
    const CV_CFL_X64: u16 = 0xd0;
    const CV_CFL_ARM64: u16 = 0xf6;
    out.u32(CV_CFL_C);
    out.u16(if arch == Architecture::Aarch64 {
        CV_CFL_ARM64
    } else {
        CV_CFL_X64
    });
    let part = |text: &str| text.parse::<u16>().unwrap_or(0);
    // The front end's version and the back end's, of four numbers each.
    for _ in 0..2 {
        out.u16(part(env!("CARGO_PKG_VERSION_MAJOR")));
        out.u16(part(env!("CARGO_PKG_VERSION_MINOR")));
        out.u16(part(env!("CARGO_PKG_VERSION_PATCH")));
        out.u16(0);
    }
    out.name(concat!("cheby ", env!("CARGO_PKG_VERSION")));
}

/// The functions that inline sites name.
#[derive(Debug, Default)]
struct Inlinees(Vec<Inlinee>);

/// A function that was inlined.
#[derive(Debug)]
struct Inlinee {
    name: String,
    /// Its `LF_FUNC_ID`.
    id: u32,
    /// The line that the sites' annotations count from.
    line: u32,
}

impl Inlinees {
    /// The inlinee `name`, made on first use. `line` is then the line its
    /// sites count from.
    fn get(&mut self, name: &str, line: u32, types: &mut Types) -> Result<(u32, u32), LinkError> {
        if let Some(known) = self.0.iter().find(|i| i.name == name) {
            return Ok((known.id, known.line));
        }
        let id = types.function(name)?;
        self.0.push(Inlinee {
            name: name.to_owned(),
            id,
            line,
        });
        Ok((id, line))
    }
}

/// A function as its symbols are written.
struct Code<'a> {
    name: &'a str,
    local: bool,
    len: u32,
    rows: &'a [SourceRow],
    debug: &'a FunctionDebug,
    source: &'a str,
    arch: Architecture,
}

/// The memory of the constant that `var` is wherever it has a place, and
/// `None` for any other variable.
fn constant(var: &RecordVar) -> Option<Memory> {
    let (first, rest) = var.ranges.split_first()?;
    if rest.iter().any(|range| range.loc != first.loc) {
        return None;
    }
    match first.loc {
        VarLoc::Reg(_) | VarLoc::Frame(_) => None,
        VarLoc::Const(bits) => Some(Memory::Value(bits)),
        VarLoc::Object(symbol) => Some(Memory::AddressOf(symbol)),
        VarLoc::Word(symbol) => Some(Memory::Word(symbol)),
    }
}

/// A stretch of a function's code in one scope and with one row.
#[derive(Clone, Copy)]
struct Piece {
    start: u32,
    /// The inline scope: 0 for the function's own code.
    scope: u32,
    line: Option<u32>,
}

impl Code<'_> {
    /// The function's `.debug$S`.
    fn symbols(&self, types: &mut Types, inlinees: &mut Inlinees) -> Result<Symbols, LinkError> {
        let pieces = self.pieces();
        let mut out = Buffer::default();
        let mut places = Vec::new();
        let mut constants = Vec::new();
        out.u32(SIGNATURE);
        out.subsection(DEBUG_S_SYMBOLS, |out| {
            let kind = if self.local { S_LPROC32 } else { S_GPROC32 };
            out.symbol(kind, |out| {
                // The parent, the end and the next, which the linker fills.
                out.u32(0);
                out.u32(0);
                out.u32(0);
                out.u32(self.len);
                // Where the prologue ends and the epilogue starts: not told.
                out.u32(0);
                out.u32(0);
                out.u32(types.procedure);
                places.extend(out.place(0));
                // It has a frame pointer.
                out.0.push(1);
                out.name(self.name);
            })?;
            for var in &self.debug.vars {
                if let Some(memory) = constant(var) {
                    let (number, _) = types.of(var)?;
                    out.symbol(S_LDATA32, |out| {
                        out.u32(number);
                        let place = out.place(0);
                        constants.extend(place.map(|Place { at, .. }| Constant { at, memory }));
                        out.name(&var.name);
                    })?;
                } else {
                    self.variable(out, var, types, &mut places)?;
                }
            }
            self.sites(out, &pieces, types, inlinees)?;
            out.symbol(S_END, |_| {})
        })?;
        let lines = self.lines(&pieces, 0);
        if !lines.is_empty() {
            out.subsection(DEBUG_S_LINES, |out| {
                places.extend(out.place(0));
                // No columns.
                out.u16(0);
                out.u32(self.len);
                out.u32(FILE);
                out.u32(number(lines.len())?);
                // The block's own length, its header of 12 bytes included.
                out.u32(number(lines.len().saturating_mul(8).saturating_add(12))?);
                for &(offset, line) in &lines {
                    out.u32(offset);
                    out.u32(line.min(MAX_LINE) | STATEMENT);
                }
                Ok(())
            })?;
        }
        Ok(Symbols {
            bytes: out.0,
            places,
            constants,
        })
    }

    /// The variable `var` and where it lives. One that lives nowhere is
    /// marked as optimized out.
    fn variable(
        &self,
        out: &mut Buffer,
        var: &RecordVar,
        types: &mut Types,
        places: &mut Vec<Place>,
    ) -> Result<(), LinkError> {
        const IS_PARAMETER: u16 = 1;
        const IS_OPTIMIZED_OUT: u16 = 1 << 8;
        let (number, size) = types.of(var)?;
        let mut found = Vec::with_capacity(var.ranges.len());
        for range in &var.ranges {
            let place = match range.loc {
                VarLoc::Reg(reg) => register(self.arch, reg, size).map(|reg| (reg, None)),
                VarLoc::Frame(offset) => i32::try_from(offset.saturating_add(FRAME_TO_CFA))
                    .ok()
                    .map(|offset| (frame_pointer(self.arch), Some(offset))),
                VarLoc::Const(_) | VarLoc::Object(_) | VarLoc::Word(_) => None,
            };
            found.extend(place.map(|place| (range.start, range.end.min(self.len), place)));
        }
        let mut flags = if var.param { IS_PARAMETER } else { 0 };
        if found.is_empty() {
            flags |= IS_OPTIMIZED_OUT;
        }
        out.symbol(S_LOCAL, |out| {
            out.u32(number);
            out.u16(flags);
            out.name(&var.name);
        })?;
        for (mut start, end, (register, offset)) in found {
            while start < end {
                let len = end.saturating_sub(start).min(MAX_RANGE);
                let kind = match offset {
                    Some(_) => S_DEFRANGE_REGISTER_REL,
                    None => S_DEFRANGE_REGISTER,
                };
                out.symbol(kind, |out| {
                    out.u16(register);
                    // No attributes.
                    out.u16(0);
                    if let Some(offset) = offset {
                        out.0.extend(offset.to_le_bytes());
                    }
                    places.extend(out.place(start));
                    out.u16(u16::try_from(len).unwrap_or(u16::MAX));
                })?;
                start = start.saturating_add(len);
            }
        }
        Ok(())
    }

    /// The code cut where its row or its scope changes. The code before the
    /// first row is the prologue, which gets that row's line.
    fn pieces(&self) -> Vec<Piece> {
        let mut cuts: Vec<u32> = std::iter::once(0)
            .chain(self.rows.iter().map(|row| row.offset))
            .chain(self.debug.scope_rows.iter().map(|&(offset, _)| offset))
            .filter(|&offset| offset < self.len)
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        cuts.into_iter()
            .map(|start| {
                let row = self.rows.partition_point(|row| row.offset <= start);
                let row = self.rows.get(row.saturating_sub(1));
                let scopes = &self.debug.scope_rows;
                let scope = scopes.partition_point(|&(offset, _)| offset <= start);
                let scope = scope.checked_sub(1).and_then(|at| scopes.get(at));
                Piece {
                    start,
                    scope: scope.map_or(0, |&(_, scope)| scope),
                    line: row.map(|row| row.line),
                }
            })
            .collect()
    }

    /// The scope `n`, and `None` for the function's own code.
    fn scope(&self, n: u32) -> Option<&RecordScope> {
        let at = usize::try_from(n.checked_sub(1)?).ok()?;
        self.debug.scopes.get(at)
    }

    /// The line of `piece` as the code of `scope` sees it: its own, or that
    /// of the call in `scope` that the piece was inlined for. `None` when
    /// the piece is not in `scope`, or has no line.
    fn line_in(&self, piece: Piece, scope: u32) -> Option<u32> {
        let mut at = piece.scope;
        let mut line = piece.line;
        // Each scope comes after its parent, so the walk ends.
        while at != scope {
            let inner = self.scope(at)?;
            if let Some(call) = inner.call.as_deref() {
                line = self.call_line(call).or(line);
            }
            at = inner.parent;
        }
        line
    }

    /// The line of a call's location, `path:line:column` (D-856), in the
    /// record's file.
    fn call_line(&self, call: &str) -> Option<u32> {
        let mut parts = call.rsplitn(3, ':');
        let _column = parts.next()?;
        let line = parts.next()?.parse().ok()?;
        (parts.next()? == self.source).then_some(line)
    }

    /// Where the line changes in the code that belongs to `scope`. A line has
    /// an entry for each of its stretches, though `cdb` then calls a
    /// breakpoint there ambiguous: without them a frame in rare code, such as
    /// the call that panics, has no line or a wrong one (D-3260).
    fn lines(&self, pieces: &[Piece], scope: u32) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        for &piece in pieces {
            if let Some(line) = self.line_in(piece, scope)
                && out.last().is_none_or(|&(_, last)| last != line)
            {
                out.push((piece.start, line));
            }
        }
        out
    }

    /// The inline sites of the function (module documentation), each after
    /// its parent and before the parent's end.
    fn sites(
        &self,
        out: &mut Buffer,
        pieces: &[Piece],
        types: &mut Types,
        inlinees: &mut Inlinees,
    ) -> Result<(), LinkError> {
        let ranges = scope_ranges(self.debug, self.len);
        // The sites that are open, from the outermost in.
        let mut open: Vec<u32> = Vec::new();
        for n in self.nested() {
            let Some(scope) = self.scope(n) else {
                continue;
            };
            let at = usize::try_from(n).unwrap_or(usize::MAX).saturating_sub(1);
            let Some(code) = ranges.get(at).filter(|code| !code.is_empty()) else {
                continue;
            };
            while open.last().is_some_and(|&last| last != scope.parent) {
                open.pop();
                out.symbol(S_INLINESITE_END, |_| {})?;
            }
            open.push(n);
            let first = pieces
                .iter()
                .filter(|piece| piece.scope == n)
                .filter_map(|piece| piece.line)
                .min()
                .unwrap_or(1);
            let (id, base) = inlinees.get(&scope.name, first, types)?;
            let notes = self.annotations(pieces, n, code, base);
            out.symbol(S_INLINESITE, |out| {
                out.u32(0);
                out.u32(0);
                out.u32(id);
                out.0.extend(notes);
            })?;
        }
        for _ in open {
            out.symbol(S_INLINESITE_END, |_| {})?;
        }
        Ok(())
    }

    /// The scopes' numbers, each after its parent and followed by the scopes
    /// inside it.
    fn nested(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.debug.scopes.len());
        let count = u32::try_from(self.debug.scopes.len()).unwrap_or(u32::MAX);
        let mut children: Vec<Vec<u32>> = vec![Vec::new(); self.debug.scopes.len()];
        let mut stack = Vec::new();
        for n in (1..=count).rev() {
            let parent = self.scope(n).map_or(0, |scope| scope.parent);
            match parent.checked_sub(1).and_then(|p| usize::try_from(p).ok()) {
                None => stack.push(n),
                Some(p) => {
                    if let Some(list) = children.get_mut(p) {
                        list.push(n);
                    }
                }
            }
        }
        while let Some(n) = stack.pop() {
            out.push(n);
            let at = usize::try_from(n).unwrap_or(usize::MAX).saturating_sub(1);
            if let Some(list) = children.get_mut(at) {
                stack.append(list);
            }
        }
        out
    }

    /// The annotations of the inline site of `scope`, whose code is the
    /// ranges `code`: the lines of its code, counted from the line `base`.
    fn annotations(&self, pieces: &[Piece], scope: u32, code: &[(u32, u32)], base: u32) -> Vec<u8> {
        const CHANGE_CODE_OFFSET: u32 = 3;
        const CHANGE_CODE_LENGTH: u32 = 4;
        const CHANGE_LINE_OFFSET: u32 = 6;
        const CHANGE_CODE_AND_LINE_OFFSET: u32 = 11;
        let mut out = Vec::new();
        let (mut at, mut line) = (0_u32, base);
        for &(start, end) in code {
            let mut open = false;
            for &piece in pieces.iter().filter(|p| (start..end).contains(&p.start)) {
                let next = self.line_in(piece, scope).unwrap_or(line);
                if open && next == line {
                    continue;
                }
                open = true;
                let lines = signed(line, next);
                let bytes = piece.start.saturating_sub(at);
                if lines < 8 && bytes < 16 {
                    note(&mut out, CHANGE_CODE_AND_LINE_OFFSET);
                    note(&mut out, lines << 4 | bytes);
                } else {
                    if lines != 0 {
                        note(&mut out, CHANGE_LINE_OFFSET);
                        note(&mut out, lines);
                    }
                    note(&mut out, CHANGE_CODE_OFFSET);
                    note(&mut out, bytes);
                }
                (at, line) = (piece.start, next);
            }
            note(&mut out, CHANGE_CODE_LENGTH);
            note(&mut out, end.saturating_sub(at));
            at = end;
        }
        out
    }
}

/// The frame pointer on `arch`, `rbp` or `x29`, by `CodeView`'s number.
fn frame_pointer(arch: Architecture) -> u16 {
    if arch == Architecture::Aarch64 {
        79
    } else {
        334
    }
}

/// `CodeView`'s number of the register with DWARF's number `reg` on `arch`,
/// for a value of `size` bytes: each size of a register has its own.
/// `None` for a register that holds no variable.
pub(crate) fn register(arch: Architecture, reg: u16, size: u16) -> Option<u16> {
    /// `rax`, `rdx`, `rcx`, `rbx`, `rsi`, `rdi`, `rbp` and `rsp`, DWARF's
    /// order, each for 1, 2, 4 and 8 bytes.
    const LEGACY: [[u16; 4]; 8] = [
        [1, 9, 17, 328],
        [3, 11, 19, 331],
        [2, 10, 18, 330],
        [4, 12, 20, 329],
        [324, 15, 23, 332],
        [325, 16, 24, 333],
        [326, 14, 22, 334],
        [327, 13, 21, 335],
    ];
    /// The first of `r8` to `r15` for the same sizes.
    const NEW: [u16; 4] = [344, 352, 360, 336];
    let class = usize::try_from(size.checked_ilog2()?).ok()?;
    let from = |first: u16, reg: u16, base: u16| base.checked_add(reg.checked_sub(first)?);
    if arch == Architecture::Aarch64 {
        // `w0` and `x0`, then `s0` and `d0`.
        return match (reg, size) {
            (0..=30, ..=4) => from(0, reg, 10),
            (0..=31, 8) => from(0, reg, 50),
            (64..=95, 4) => from(64, reg, 100),
            (64..=95, 8) => from(64, reg, 140),
            _ => None,
        };
    }
    match reg {
        0..=7 => LEGACY.get(usize::from(reg))?.get(class).copied(),
        8..=15 => from(8, reg, *NEW.get(class)?),
        // `xmm0` to `xmm7`, then `xmm8` to `xmm15`.
        17..=24 => from(17, reg, 154),
        25..=32 => from(25, reg, 252),
        _ => None,
    }
}

/// The change from the line `from` to the line `to` as an annotation holds
/// it: its amount, with the sign in the lowest bit.
const fn signed(from: u32, to: u32) -> u32 {
    if to >= from {
        to.saturating_sub(from) << 1
    } else {
        from.saturating_sub(to) << 1 | 1
    }
}

/// Appends `value` as an annotation holds a number: in one, two or four
/// bytes, the highest first, whose top bits tell how many. A number past 29
/// bits, which no function reaches, is cut.
fn note(out: &mut Vec<u8>, value: u32) {
    let [a, b, c, d] = value.to_be_bytes();
    if value < 0x80 {
        out.push(d);
    } else if value < 0x4000 {
        out.extend([c | 0x80, d]);
    } else {
        out.extend([a & 0x1f | 0xc0, b, c, d]);
    }
}

/// The `.debug$T` in the making.
struct Types {
    out: Buffer,
    next: u32,
    /// The type of every function: it takes nothing and returns nothing, as
    /// a DWARF subprogram of ours names no types either.
    procedure: u32,
    /// The structures made so far, by name.
    words: BTreeMap<String, u32>,
    /// What each structure holds, once there is one: its base alone.
    base: Option<u32>,
}

impl Types {
    fn new() -> Result<Self, LinkError> {
        let mut out = Buffer::default();
        out.u32(SIGNATURE);
        let mut types = Self {
            out,
            next: FIRST_TYPE,
            procedure: 0,
            words: BTreeMap::new(),
            base: None,
        };
        let arguments = types.add(LF_ARGLIST, |out| out.u32(0))?;
        types.procedure = types.add(LF_PROCEDURE, |out| {
            out.u32(T_VOID);
            // The C calling convention, no attributes and no parameters.
            out.u32(0);
            out.u32(arguments);
        })?;
        Ok(types)
    }

    /// The identity of the function `name`, in no scope.
    fn function(&mut self, name: &str) -> Result<u32, LinkError> {
        let procedure = self.procedure;
        self.add(LF_FUNC_ID, |out| {
            out.u32(0);
            out.u32(procedure);
            out.name(name);
        })
    }

    /// The type of `var` and its size in bytes (module documentation).
    fn of(&mut self, var: &RecordVar) -> Result<(u32, u16), LinkError> {
        Ok(match var.repr {
            Repr::Value => (self.word(&var.ty)?, 8),
            Repr::Int | Repr::I64 => (0x13, 8),
            Repr::U64 => (T_UQUAD, 8),
            Repr::Float => (0x41, 8),
            Repr::Bool => (0x30, 1),
            Repr::I8 => (0x10, 1),
            Repr::I16 => (0x11, 2),
            Repr::I32 => (0x74, 4),
            Repr::U8 => (0x20, 1),
            Repr::U16 => (0x21, 2),
            Repr::U32 => (0x75, 4),
            Repr::F32 => (0x40, 4),
        })
    }

    /// The structure `name` of one uniform word, whose base is [`VALUE`].
    fn word(&mut self, name: &str) -> Result<u32, LinkError> {
        if let Some(&known) = self.words.get(name) {
            return Ok(known);
        }
        let base = if let Some(base) = self.base {
            base
        } else {
            let value = self.value()?;
            self.add(LF_FIELDLIST, |out| {
                out.u16(LF_BCLASS);
                out.u16(PUBLIC);
                out.u32(value);
                // Its place in the structure.
                out.u16(0);
            })?
        };
        self.base = Some(base);
        let number = self.structure(name, base)?;
        self.words.insert(name.to_owned(), number);
        Ok(number)
    }

    /// The structure [`VALUE`], whose one member `word` is the word.
    fn value(&mut self) -> Result<u32, LinkError> {
        let members = self.add(LF_FIELDLIST, |out| {
            out.u16(LF_MEMBER);
            out.u16(PUBLIC);
            out.u32(T_UQUAD);
            // Its place in the structure.
            out.u16(0);
            out.name("word");
        })?;
        self.structure(VALUE, members)
    }

    /// The structure `name` of 8 bytes that holds `fields`, a member or a
    /// base.
    fn structure(&mut self, name: &str, fields: u32) -> Result<u32, LinkError> {
        self.add(LF_STRUCTURE, |out| {
            // One field, no properties, the fields, no list of derived
            // structures, no table of methods, and the size.
            out.u16(1);
            out.u16(0);
            out.u32(fields);
            out.u32(0);
            out.u32(0);
            out.u16(8);
            out.name(name);
        })
    }

    /// Adds a type and gives its number.
    fn add(&mut self, kind: u16, fill: impl FnOnce(&mut Buffer)) -> Result<u32, LinkError> {
        const LF_PAD0: u8 = 0xf0;
        self.out.record(kind, fill, |left| LF_PAD0 | left)?;
        let number = self.next;
        self.next = number.saturating_add(1);
        Ok(number)
    }
}

/// The bytes of a section.
#[derive(Debug, Default)]
struct Buffer(Vec<u8>);

impl Buffer {
    fn u16(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }

    /// `name`, cut at [`MAX_NAME`] bytes, and a zero.
    fn name(&mut self, name: &str) {
        let end = name.floor_char_boundary(MAX_NAME);
        let name = name.get(..end).unwrap_or(name);
        self.0.extend(name.as_bytes());
        self.0.push(0);
    }

    /// Room for a place in the function, `offset` bytes into its code.
    fn place(&mut self, offset: u32) -> Option<Place> {
        let at = u32::try_from(self.0.len()).ok()?;
        self.u32(0);
        self.u16(0);
        Some(Place { at, offset })
    }

    /// A subsection of `.debug$S`: its kind, the length of what `fill`
    /// writes, and that, padded.
    fn subsection(
        &mut self,
        kind: u32,
        fill: impl FnOnce(&mut Self) -> Result<(), LinkError>,
    ) -> Result<(), LinkError> {
        self.u32(kind);
        let at = self.0.len();
        self.u32(0);
        let start = self.0.len();
        fill(self)?;
        let len = number(self.0.len().saturating_sub(start))?;
        self.set(at, &len.to_le_bytes());
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        Ok(())
    }

    /// A symbol, padded with zeros.
    fn symbol(&mut self, kind: u16, fill: impl FnOnce(&mut Self)) -> Result<(), LinkError> {
        self.record(kind, fill, |_| 0)
    }

    /// A symbol or a type: its length after this field, its kind and what
    /// `fill` writes, padded with `pad` of the number of bytes left.
    fn record(
        &mut self,
        kind: u16,
        fill: impl FnOnce(&mut Self),
        pad: impl Fn(u8) -> u8,
    ) -> Result<(), LinkError> {
        let at = self.0.len();
        self.u16(0);
        self.u16(kind);
        fill(self);
        let left = self
            .0
            .len()
            .next_multiple_of(4)
            .saturating_sub(self.0.len());
        for left in (1..=u8::try_from(left).unwrap_or(0)).rev() {
            self.0.push(pad(left));
        }
        let len = self.0.len().saturating_sub(at).saturating_sub(2);
        let len = u16::try_from(len).map_err(|_| too_large("a record past 64 KiB"))?;
        self.set(at, &len.to_le_bytes());
        Ok(())
    }

    fn set(&mut self, at: usize, bytes: &[u8]) {
        let place = at
            .checked_add(bytes.len())
            .and_then(|end| self.0.get_mut(at..end));
        if let Some(place) = place {
            place.copy_from_slice(bytes);
        }
    }
}

fn number(value: usize) -> Result<u32, LinkError> {
    u32::try_from(value).map_err(|_| too_large("a section past 4 GiB"))
}

fn too_large(what: &str) -> LinkError {
    LinkError::Object(format!("CodeView (D-2480): {what}"))
}
