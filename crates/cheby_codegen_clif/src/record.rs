//! Code records (D-914): what code generation defines for one unit, kept
//! apart from any object format, so the cache stores it and `cheby_link`
//! replays it into an object (D-915).
//!
//! A [`RecordingModule`] is a `cranelift_module::Module` that captures
//! every `define_function_bytes` and `define_data` instead of installing
//! them. [`RecordingModule::finish`] gives the [`CodeRecord`]:
//!
//! - the symbols in declaration order, each with its name, kind and
//!   linkage; a symbol's index in this table is its only id;
//! - each function defined, in definition order: its symbol, alignment,
//!   machine code and relocations, each naming its target by symbol index;
//! - each data object defined, in definition order: its symbol,
//!   alignment, bytes or zero-filled size, and its pointer-sized absolute
//!   relocations;
//! - the unit's source positions (D-938, D-914): the unit's source path
//!   once, D-421's diagnostic path (`src/main.cheby`, `std/io.cheby`),
//!   and each function's rows ([`crate::SourceRow`]), from which
//!   `cheby_link` writes DWARF line tables when it replays the record
//!   (D-915). Both are empty for a unit without source positions.
//! - each function's debug info ([`FunctionDebug`], D-2645, D-2646): the
//!   inline scopes of its release code and where their code lies, and the
//!   variables of its debug code with their types and locations, from
//!   which `cheby_link` writes full debug info when a build asks for it.
//!   Nothing else reads it, so a record keeps it encoded, in one piece
//!   ([`RecordDebug`], D-3103);
//! - each function's unwind data, for Windows alone
//!   ([`crate::windows_unwind`], D-3210), in one piece too
//!   ([`RecordUnwind`]).
//!
//! Nothing in a record is an address, an absolute path, a hash-map order
//! or an id other than a declaration index, so its bytes follow from the
//! order in which code generation declares and defines (D-264); a unit
//! compiled from two package paths gives one record.
//!
//! # Encoding
//!
//! [`CodeRecord::encode`] writes, little-endian, with no padding:
//!
//! | Field     | Encoding                                                                                              |
//! | --------- | ----------------------------------------------------------------------------------------------------- |
//! | magic     | the 4 bytes `cbcr`                                                                                    |
//! | version   | `u32`, [`RECORD_VERSION`]                                                                             |
//! | profile   | `u8`: 0 debug, 1 release ([`CodeRecord::profile`])                                                    |
//! | source    | 0 for none, or 1 then the path (`u32` length, UTF-8 bytes)                                            |
//! | symbols   | `u32` count, then each: kind `u8`, linkage `u8`, name (`u32` length, UTF-8 bytes)                     |
//! | functions | `u32` count, then each: symbol `u32`, align `u64`, code (`u32` length, bytes), relocations, positions |
//! | data      | `u32` count, then each: symbol `u32`, align `u64` (0: none), contents, relocations                    |
//! | debug     | `u32` length, then the debug info of every function in their order, or no byte when none has any       |
//! | unwind    | `u32` length, then for every function in their order a `u32` length and its unwind data, or no byte   |
//!
//! A symbol's kind is 0 for a function, 1 for read-only data and 2 for
//! writable data; its linkage 0 `Local`, 1 `Hidden`, 2 `Import`, 3
//! `Export`. A function's relocations are a `u32` count, then each:
//! offset `u32`, kind `u8` ([`RECORD_RELOCS`]), symbol `u32`, addend
//! `i64`. Its positions are a `u32` count of rows, then each row as three
//! unsigned LEB128 numbers, relative to the row before (the first to
//! offset 0, line 1, column 1): the offset's increase (at least 1 after
//! the first row), the line's change zigzag-encoded (`2n` for an increase
//! of `n`, `2n - 1` for a decrease of `n`), and the column itself. A data
//! object's contents are 0 then its bytes (`u32` length, bytes), or 1
//! then the zero-filled size (`u64`); its relocations are a `u32` count,
//! then each: offset `u32`, symbol `u32`, addend `i64`, every one an
//! absolute pointer-sized word. Nothing follows the unwind data.
//!
//! A function's debug info is three tables, each a `u32` count, with every
//! number below unsigned LEB128 and every text a `u32` length and UTF-8
//! bytes. The inline scopes: each its name, its parent, its call's
//! location (0 for none, or 1 then the text) and a `u8` that is 1 for a
//! tail call. The scope rows: each the offset's increase over the row
//! before (the first over 0) and the scope. The variables: each its name,
//! its type, its representation as a `u8` (0 `Value`, 1 `Int`, 2 `Float`,
//! 3 `Bool`, 4 to 7 `I8` to `I64`, 8 to 11 `U8` to `U64`, 12 `F32`), a
//! `u8` that is 1 for a parameter, and a count of ranges, each its start,
//! its length and its place ([`VarLoc`]): 0 then a DWARF register number,
//! 1 then an offset from the canonical frame address, zigzag-encoded, 2 then
//! a value's bits, or 3 or 4 then the symbol of the data object that the
//! value points at or that holds it.
//!
//! Version 2 (D-938) added the source and the positions; version 1, which
//! had neither, is refused like every other ([`RecordError::Version`]).
//! Version 4 added the profile, and version 5 the debug info, which
//! version 6 moved behind the data (D-3103). Version 7 added the unwind
//! data (D-3210), and version 8 the places 2 to 4 of a variable (D-3227).
//!
//! [`CodeRecord::decode`] reads exactly this form and never panics
//! (D-422): every length and count is checked against the bytes that
//! remain, nothing is preallocated from a count, and the result is checked
//! as [`RecordingModule::finish`] checks a fresh record, so
//! `encode(decode(b)) == b` for every `b` it accepts. It takes the debug
//! info as it is: [`CodeRecord::function_debug`], which a build with full
//! debug info calls, reads and checks it. So does
//! [`CodeRecord::function_unwind`] for the unwind data.

use std::fmt;

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir;
use cranelift_codegen::isa::{OwnedTargetIsa, TargetIsa};
use cranelift_module::{
    DataDescription, DataId, FuncId, Init, Linkage, Module, ModuleDeclarations, ModuleError,
    ModuleReloc, ModuleRelocTarget, ModuleResult,
};

use crate::{CodegenError, SourceRow};

/// How a variable's value is held ([`RecordVar::repr`]), as MIR names it.
pub use cheby_mir::Repr;

/// The version of [`CodeRecord`]'s encoding. A record of another version
/// is refused, never read. Version 2 holds the source positions of D-938.
/// Version 3 (D-1041) holds the module records' function names. Version 4
/// holds the profile. Version 5 holds each function's debug info (D-2645,
/// D-2646), and version 6 holds it in one piece (D-3103). Version 7 holds
/// the unwind data of code for Windows (D-3210), and version 8 the variables
/// that are constants (D-3227).
pub const RECORD_VERSION: u32 = 8;

/// The first bytes of an encoded record.
const MAGIC: [u8; 4] = *b"cbcr";

/// The relocation kinds a record holds, with their codes in the encoding:
/// the PC-relative kinds D-913's code model leaves in text on x86-64 and
/// aarch64, and `Abs8`, the pointer-sized absolute kind.
pub const RECORD_RELOCS: [(u8, Reloc); 6] = [
    (1, Reloc::Abs8),
    (2, Reloc::X86PCRel4),
    (3, Reloc::X86CallPCRel4),
    (4, Reloc::Arm64Call),
    (5, Reloc::Aarch64AdrPrelPgHi21),
    (6, Reloc::Aarch64AddAbsLo12Nc),
];

/// The bytes a data relocation writes: one 64-bit word.
const POINTER_BYTES: u64 = 8;

/// The largest alignment a record's function or data object may ask for:
/// 64 KiB, the largest page size of the targets M3 writes. Code generation
/// asks for far less ([`crate::FUNCTION_ALIGN`] for code, 8 bytes for
/// data). An object writer pads its section up to the alignment, so a
/// larger one, which only a corrupt record holds, is refused by
/// [`CodeRecord::check`] instead of reaching the writer, where it would
/// panic or abort the process on the allocation (D-422).
pub const MAX_ALIGN: u64 = 1 << 16;

/// What a symbol names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// Code.
    Function,
    /// A data object, writable or read-only.
    Data {
        /// Whether the object is writable.
        writable: bool,
    },
}

/// A symbol's linkage, as `cranelift_module::Linkage` has it, without
/// `Preemptible`, which code generation never declares (D-917).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolLinkage {
    /// Defined by the record, visible only inside its object.
    Local,
    /// Defined by the record, global with hidden visibility (D-917).
    Hidden,
    /// Defined elsewhere.
    Import,
    /// Defined by the record and exported (only `main`, in the program
    /// object).
    Export,
}

impl SymbolLinkage {
    /// The `cranelift_module` linkage.
    #[must_use]
    pub const fn linkage(self) -> Linkage {
        match self {
            Self::Local => Linkage::Local,
            Self::Hidden => Linkage::Hidden,
            Self::Import => Linkage::Import,
            Self::Export => Linkage::Export,
        }
    }

    /// The record's linkage for `linkage`, `None` for `Preemptible`.
    #[must_use]
    pub const fn from_linkage(linkage: Linkage) -> Option<Self> {
        match linkage {
            Linkage::Local => Some(Self::Local),
            Linkage::Hidden => Some(Self::Hidden),
            Linkage::Import => Some(Self::Import),
            Linkage::Export => Some(Self::Export),
            Linkage::Preemptible => None,
        }
    }

    /// Whether the record defines a symbol of this linkage.
    #[must_use]
    pub const fn is_defined(self) -> bool {
        !matches!(self, Self::Import)
    }

    const fn code(self) -> u8 {
        match self {
            Self::Local => 0,
            Self::Hidden => 1,
            Self::Import => 2,
            Self::Export => 3,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Local),
            1 => Some(Self::Hidden),
            2 => Some(Self::Import),
            3 => Some(Self::Export),
            _ => None,
        }
    }
}

impl SymbolKind {
    const fn code(self) -> u8 {
        match self {
            Self::Function => 0,
            Self::Data { writable: false } => 1,
            Self::Data { writable: true } => 2,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Function),
            1 => Some(Self::Data { writable: false }),
            2 => Some(Self::Data { writable: true }),
            _ => None,
        }
    }
}

/// One symbol of a record's table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordSymbol {
    /// Its name, as code generation declared it (D-456).
    pub name: String,
    /// Function or data.
    pub kind: SymbolKind,
    /// Its linkage once every declaration merged (D-917).
    pub linkage: SymbolLinkage,
}

/// A relocation in a function's code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordReloc {
    /// Its offset in the code.
    pub offset: u32,
    /// Its kind, one of [`RECORD_RELOCS`].
    pub kind: Reloc,
    /// The target, an index into [`CodeRecord::symbols`].
    pub symbol: u32,
    /// The addend.
    pub addend: i64,
}

/// One function a record defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordFunction {
    /// The function's symbol, an index into [`CodeRecord::symbols`].
    pub symbol: u32,
    /// Its alignment in bytes, a power of two.
    pub align: u64,
    /// Its machine code.
    pub bytes: Vec<u8>,
    /// Its relocations, in the order code generation gave them.
    pub relocs: Vec<RecordReloc>,
    /// Its source rows (D-938), sorted by strictly increasing offset, each
    /// inside the code, lines and columns from 1, in the record's
    /// [`CodeRecord::source`]; empty for code without positions.
    pub positions: Vec<SourceRow>,
}

/// What full debug info knows of a function besides its rows (D-2481):
/// the inline scopes of release code (D-2607) and where their code lies,
/// and the variables of debug code with where they live (D-2646). A
/// record always holds them, and `cheby_link` writes them into an object
/// only when the build asks for full debug info (D-2645).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FunctionDebug {
    /// The function's inline scopes: entry `n` is scope `n + 1`, each
    /// after its parent, as [`cheby_mir::Positions::scopes`] holds them.
    pub scopes: Vec<RecordScope>,
    /// Where each scope's code starts: `(offset, scope)`, scope 0 for the
    /// function's own code, which the code starts in. Sorted by strictly
    /// increasing offset inside the code, a row only where the scope
    /// changes; empty without scopes.
    pub scope_rows: Vec<(u32, u32)>,
    /// The function's variables, one per name, in the order their names
    /// were first bound; empty in release code.
    pub vars: Vec<RecordVar>,
}

impl FunctionDebug {
    /// Whether it holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scopes.is_empty() && self.scope_rows.is_empty() && self.vars.is_empty()
    }
}

/// The debug info of a record's functions, encoded (D-3103). Only a build
/// with full debug info reads it, through [`CodeRecord::function_debug`]:
/// `cheby run` and the other builds carry it as bytes and never look
/// inside.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordDebug(Vec<u8>);

impl RecordDebug {
    /// The debug info of `functions`, one for each function of a record, in
    /// the record's order.
    #[must_use]
    pub fn of(functions: &[FunctionDebug]) -> Self {
        let mut out = Writer(Vec::new());
        if functions.iter().any(|f| !f.is_empty()) {
            for function in functions {
                out.debug(function);
            }
        }
        Self(out.0)
    }

    /// Whether no function has any.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The unwind data of a record's functions for Windows (D-3210), encoded:
/// only the link of an executable reads it, through
/// [`CodeRecord::function_unwind`]. Empty on every other target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordUnwind(Vec<u8>);

impl RecordUnwind {
    /// The unwind data of `functions`, one for each function of a record, in
    /// the record's order, as [`crate::windows_unwind`] gives it.
    #[must_use]
    pub fn of<T: AsRef<[u8]>>(functions: &[T]) -> Self {
        let mut out = Writer(Vec::new());
        if functions.iter().any(|f| !f.as_ref().is_empty()) {
            for function in functions {
                out.blob(function.as_ref());
            }
        }
        Self(out.0)
    }

    /// Whether no function has any.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A call that release inlining replaced with its callee's body (D-2607),
/// as a record keeps it for debug info.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordScope {
    /// The inlined function's display name (D-1041).
    pub name: String,
    /// The scope the call was made in: 0 for the function's own code,
    /// else an earlier scope's number.
    pub parent: u32,
    /// The call's location, `path:line:column` (D-856), when it has one.
    pub call: Option<String>,
    /// Whether the call was a tail call (D-015).
    pub tail: bool,
}

/// A variable of a function's debug code (D-2646): a source binding, with
/// where its value lives over the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordVar {
    /// Its name, as written.
    pub name: String,
    /// Its type as users write it (D-463).
    pub ty: String,
    /// How the value is held: an unboxed number or a uniform word.
    pub repr: Repr,
    /// Whether it is a parameter of the function.
    pub param: bool,
    /// Where it lives, sorted by start, the ranges apart; empty where code
    /// generation kept it nowhere.
    pub ranges: Vec<VarRange>,
}

/// Where a variable lives over the code from `start` up to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarRange {
    pub start: u32,
    pub end: u32,
    pub loc: VarLoc,
}

/// A place that holds a variable's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarLoc {
    /// A register, by its DWARF number.
    Reg(u16),
    /// The stack, this many bytes from the canonical frame address, the
    /// caller's stack pointer before the call.
    Frame(i64),
    /// Nowhere: the value is a constant (D-3227), and these are its bits, in
    /// the low bytes that its representation has.
    Const(u64),
    /// Nowhere: the value is the address of this data object, by its symbol's
    /// index, such as a string literal's.
    Object(u32),
    /// In this data object of 8 bytes, by its symbol's index: the import word
    /// of a static object of the runtime (D-913).
    Word(u32),
}

/// A data object's contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordContents {
    /// These bytes.
    Bytes(Vec<u8>),
    /// This many zero bytes. A zero-filled object has no relocations: one
    /// with relocations is recorded as [`RecordContents::Bytes`] of zeros,
    /// since object formats keep zero-filled sections out of the file and
    /// cannot relocate into them.
    Zeros(u64),
}

impl RecordContents {
    /// The size in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            Self::Zeros(size) => *size,
        }
    }
}

/// A relocation in a data object: an absolute pointer-sized word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordDataReloc {
    /// Its offset in the object.
    pub offset: u32,
    /// The target, an index into [`CodeRecord::symbols`].
    pub symbol: u32,
    /// The addend.
    pub addend: i64,
}

/// One data object a record defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordData {
    /// The object's symbol, an index into [`CodeRecord::symbols`].
    pub symbol: u32,
    /// Its alignment in bytes, a power of two, or `None` for the module's
    /// default.
    pub align: Option<u64>,
    /// Its contents.
    pub contents: RecordContents,
    /// Its relocations: the function relocations of its
    /// `DataDescription`, then the data relocations, as
    /// `DataDescription::all_relocs` orders them.
    pub relocs: Vec<RecordDataReloc>,
}

/// One unit's code record (D-914).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeRecord {
    /// Every symbol declared, in declaration order; its index is the
    /// symbol's id in the record.
    pub symbols: Vec<RecordSymbol>,
    /// The functions defined, in definition order.
    pub functions: Vec<RecordFunction>,
    /// The data objects defined, in definition order.
    pub data: Vec<RecordData>,
    /// The unit's source path, D-421's diagnostic path (`src/main.cheby`,
    /// `std/io.cheby`), relative and `/`-separated, never absolute
    /// (D-938); `None` for units without source
    /// (the entries unit). A record whose functions have rows names one.
    pub source: Option<String>,
    /// The profile the record's code was compiled in. A release record
    /// calls its callees' symbols directly and may use other Cranelift
    /// settings, so the JIT and the linker refuse a batch that mixes
    /// profiles.
    pub profile: cheby_mir::Profile,
    /// What full debug info adds to the functions' rows (D-2645, D-2646):
    /// the calls inlined into each and their code, and its variables. Empty
    /// for code without positions. [`CodeRecord::function_debug`] reads it.
    pub debug: RecordDebug,
    /// The unwind data of each function for Windows, encoded (D-3210), and
    /// empty for another target.
    pub unwind: RecordUnwind,
}

/// Why a record could not be made, read or replayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    /// The bytes or the record are not well formed.
    Malformed(&'static str),
    /// The encoding has another version.
    Version(u32),
    /// A symbol of linkage `Local`, `Hidden` or `Export` was never defined.
    Undefined(String),
    /// Code generation asked for something a record does not hold.
    Unsupported(String),
    /// Code generation failed while recording (`CodegenError` is
    /// `Clone + Eq`).
    Codegen(CodegenError),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "a malformed code record: {what}"),
            Self::Version(found) => write!(
                f,
                "a code record of version {found}, expected {RECORD_VERSION}"
            ),
            Self::Undefined(name) => {
                write!(f, "the code record declares `{name}` but never defines it")
            }
            Self::Unsupported(what) => write!(f, "a code record cannot hold {what}"),
            Self::Codegen(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<CodegenError> for RecordError {
    fn from(error: CodegenError) -> Self {
        Self::Codegen(error)
    }
}

/// A `cranelift_module::Module` that captures what code generation
/// defines (D-914), for [`RecordingModule::finish`].
pub struct RecordingModule {
    isa: OwnedTargetIsa,
    declarations: ModuleDeclarations,
    /// Every symbol, in declaration order.
    symbols: Vec<RecordSymbol>,
    /// Whether each symbol is defined, by symbol index.
    defined: Vec<bool>,
    /// The symbol index of each `FuncId`, by its index.
    funcs: Vec<u32>,
    /// The symbol index of each `DataId`, by its index.
    datas: Vec<u32>,
    functions: Vec<RecordFunction>,
    /// The debug info of each of `functions`.
    debug: Vec<FunctionDebug>,
    /// The unwind data of each of `functions` (D-3210).
    unwind: Vec<Vec<u8>>,
    /// The index in `functions` of the function each symbol names, by
    /// symbol index.
    function_of: Vec<Option<usize>>,
    data: Vec<RecordData>,
    /// The first request a record cannot hold; [`RecordingModule::finish`]
    /// returns it.
    failed: Option<String>,
    /// The record's [`CodeRecord::source`].
    source: Option<String>,
    /// The record's [`CodeRecord::profile`].
    profile: cheby_mir::Profile,
}

impl fmt::Debug for RecordingModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingModule")
            .field("isa", &self.isa.triple())
            .field("symbols", &self.symbols.len())
            .field("functions", &self.functions.len())
            .field("data", &self.data.len())
            .finish_non_exhaustive()
    }
}

impl RecordingModule {
    /// An empty recording module for `isa`.
    #[must_use]
    pub fn new(isa: OwnedTargetIsa) -> Self {
        Self {
            isa,
            declarations: ModuleDeclarations::default(),
            symbols: Vec::new(),
            defined: Vec::new(),
            funcs: Vec::new(),
            datas: Vec::new(),
            functions: Vec::new(),
            debug: Vec::new(),
            unwind: Vec::new(),
            function_of: Vec::new(),
            data: Vec::new(),
            failed: None,
            source: None,
            profile: cheby_mir::Profile::Debug,
        }
    }

    /// Marks the record as compiled in `profile` ([`CodeRecord::profile`]);
    /// debug unless set.
    pub const fn set_profile(&mut self, profile: cheby_mir::Profile) {
        self.profile = profile;
    }

    /// Names the unit's source file (D-421's diagnostic path) in the
    /// record ([`CodeRecord::source`]).
    pub fn set_source(&mut self, source: Option<&str>) {
        self.source = source.map(str::to_owned);
    }

    /// Gives the function `func`, defined already, its source rows
    /// (D-938), as [`crate::DefinedCode::positions`] holds them.
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] if `func` is not a function the record
    /// defines.
    pub fn set_positions(&mut self, func: FuncId, rows: Vec<SourceRow>) -> Result<(), RecordError> {
        let function = self
            .defined_at(func)
            .and_then(|at| self.functions.get_mut(at))
            .ok_or(RecordError::Malformed("positions of an undefined function"))?;
        function.positions = rows;
        Ok(())
    }

    /// Gives the function `func`, defined already, what full debug info
    /// adds to its rows (D-2645, D-2646), as
    /// [`crate::DefinedCode::debug`] holds it, with a data object where a
    /// record names its symbol.
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] if `func` is not a function the record
    /// defines, or a variable's place is not a data object it declares.
    pub fn set_debug(&mut self, func: FuncId, mut debug: FunctionDebug) -> Result<(), RecordError> {
        for range in debug.vars.iter_mut().flat_map(|var| &mut var.ranges) {
            match &mut range.loc {
                VarLoc::Object(data) | VarLoc::Word(data) => {
                    *data = self
                        .data_symbol(DataId::from_u32(*data))
                        .ok_or(RecordError::Malformed("a variable in an unknown object"))?;
                }
                VarLoc::Reg(_) | VarLoc::Frame(_) | VarLoc::Const(_) => {}
            }
        }
        let place = self
            .defined_at(func)
            .and_then(|at| self.debug.get_mut(at))
            .ok_or(RecordError::Malformed(
                "debug info of an undefined function",
            ))?;
        *place = debug;
        Ok(())
    }

    /// Gives the function `func`, defined already, its unwind data for
    /// Windows (D-3210), as [`crate::DefinedCode::unwind`] holds it.
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] if `func` is not a function the record
    /// defines.
    pub fn set_unwind(&mut self, func: FuncId, unwind: Vec<u8>) -> Result<(), RecordError> {
        let place = self
            .defined_at(func)
            .and_then(|at| self.unwind.get_mut(at))
            .ok_or(RecordError::Malformed(
                "unwind data of an undefined function",
            ))?;
        *place = unwind;
        Ok(())
    }

    /// The index in `functions` of `func`, when it is defined.
    fn defined_at(&self, func: FuncId) -> Option<usize> {
        let symbol = self.func_symbol(func)?;
        *self.function_of.get(usize::try_from(symbol).ok()?)?
    }

    /// The record, symbols in declaration order.
    ///
    /// # Errors
    ///
    /// [`RecordError::Undefined`] if a declared symbol of linkage `Local`,
    /// `Hidden` or `Export` was never defined, and
    /// [`RecordError::Unsupported`] if code generation asked for something
    /// a record does not hold.
    pub fn finish(self) -> Result<CodeRecord, RecordError> {
        if let Some(what) = self.failed {
            return Err(RecordError::Unsupported(what));
        }
        let record = CodeRecord {
            symbols: self.symbols,
            functions: self.functions,
            data: self.data,
            source: self.source,
            profile: self.profile,
            debug: RecordDebug::of(&self.debug),
            unwind: RecordUnwind::of(&self.unwind),
        };
        record.check()?;
        record.check_debug(&self.debug)?;
        Ok(record)
    }

    /// Records `what` as the first unsupported request and returns the
    /// module error code generation sees.
    fn unsupported(&mut self, what: String) -> ModuleError {
        let error = ModuleError::Compilation(cranelift_codegen::CodegenError::Unsupported(
            format!("a code record cannot hold {what}"),
        ));
        self.failed.get_or_insert(what);
        error
    }

    /// Adds `name` to the symbol table if `id` (a `FuncId` or `DataId`
    /// index into `ids`) is new, or updates its merged linkage and kind.
    #[expect(
        clippy::result_large_err,
        reason = "the error is the `Module` trait's, which its methods return as is"
    )]
    fn note_symbol(
        &mut self,
        is_function: bool,
        id: u32,
        name: &str,
        kind: SymbolKind,
        linkage: Linkage,
    ) -> ModuleResult<()> {
        let Some(linkage) = SymbolLinkage::from_linkage(linkage) else {
            return Err(self.unsupported(format!("the preemptible symbol `{name}`")));
        };
        let Ok(id) = usize::try_from(id) else {
            return Err(self.unsupported("4 Gi symbols".into()));
        };
        let ids = if is_function {
            &self.funcs
        } else {
            &self.datas
        };
        let known = ids.len();
        if let Some(&index) = ids.get(id) {
            let symbol = usize::try_from(index)
                .ok()
                .and_then(|index| self.symbols.get_mut(index))
                .ok_or_else(|| ModuleError::Undeclared(name.to_owned()))?;
            symbol.linkage = linkage;
            if let (SymbolKind::Data { writable: old }, SymbolKind::Data { writable: new }) =
                (symbol.kind, kind)
            {
                symbol.kind = SymbolKind::Data {
                    writable: old || new,
                };
            }
            return Ok(());
        }
        if id != known {
            return Err(ModuleError::Undeclared(name.to_owned()));
        }
        let Ok(index) = u32::try_from(self.symbols.len()) else {
            return Err(self.unsupported("4 Gi symbols".into()));
        };
        self.symbols.push(RecordSymbol {
            name: name.to_owned(),
            kind,
            linkage,
        });
        self.defined.push(false);
        self.function_of.push(None);
        if is_function {
            self.funcs.push(index);
        } else {
            self.datas.push(index);
        }
        Ok(())
    }

    /// The symbol index of a relocation's target.
    fn target(&self, target: &ModuleRelocTarget) -> Option<u32> {
        match *target {
            ModuleRelocTarget::User {
                namespace: 0,
                index,
            } => self.funcs.get(usize::try_from(index).ok()?).copied(),
            ModuleRelocTarget::User {
                namespace: 1,
                index,
            } => self.datas.get(usize::try_from(index).ok()?).copied(),
            ModuleRelocTarget::User { .. }
            | ModuleRelocTarget::LibCall(_)
            | ModuleRelocTarget::KnownSymbol(_)
            | ModuleRelocTarget::FunctionOffset(..) => None,
        }
    }

    /// Marks `symbol` defined, refusing an import or a second definition.
    #[expect(
        clippy::result_large_err,
        reason = "the error is the `Module` trait's, which its methods return as is"
    )]
    fn define_symbol(&mut self, symbol: u32) -> ModuleResult<()> {
        let index = usize::try_from(symbol).ok();
        let Some(entry) = index.and_then(|i| self.symbols.get(i)) else {
            return Err(ModuleError::Undeclared(format!("symbol {symbol}")));
        };
        if !entry.linkage.is_defined() {
            return Err(ModuleError::InvalidImportDefinition(entry.name.clone()));
        }
        let name = entry.name.clone();
        match index.and_then(|i| self.defined.get_mut(i)) {
            Some(defined) if !*defined => {
                *defined = true;
                Ok(())
            }
            _ => Err(ModuleError::DuplicateDefinition(name)),
        }
    }

    /// The symbol index of the function `func`, if it was declared.
    pub(crate) fn func_symbol(&self, func: FuncId) -> Option<u32> {
        self.funcs
            .get(usize::try_from(func.as_u32()).ok()?)
            .copied()
    }

    /// The symbol index of the data object `data`, if it was declared.
    pub(crate) fn data_symbol(&self, data: DataId) -> Option<u32> {
        self.datas
            .get(usize::try_from(data.as_u32()).ok()?)
            .copied()
    }

    fn symbol_name(&self, symbol: u32) -> String {
        usize::try_from(symbol)
            .ok()
            .and_then(|i| self.symbols.get(i))
            .map_or_else(|| format!("symbol {symbol}"), |s| s.name.clone())
    }
}

impl Module for RecordingModule {
    fn isa(&self) -> &dyn TargetIsa {
        &*self.isa
    }

    fn declarations(&self) -> &ModuleDeclarations {
        &self.declarations
    }

    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &ir::Signature,
    ) -> ModuleResult<FuncId> {
        if linkage == Linkage::Preemptible {
            return Err(self.unsupported(format!("the preemptible symbol `{name}`")));
        }
        let (id, merged) = self
            .declarations
            .declare_function(name, linkage, signature)?;
        self.note_symbol(true, id.as_u32(), name, SymbolKind::Function, merged)?;
        Ok(id)
    }

    /// A record names every symbol; code generation declares none
    /// anonymously.
    fn declare_anonymous_function(&mut self, _signature: &ir::Signature) -> ModuleResult<FuncId> {
        Err(self.unsupported("an anonymous function".into()))
    }

    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> ModuleResult<DataId> {
        // Refused before `ModuleDeclarations` sees it, which panics when a
        // name changes between TLS and normal data.
        if tls {
            return Err(self.unsupported(format!("the thread-local object `{name}`")));
        }
        if linkage == Linkage::Preemptible {
            return Err(self.unsupported(format!("the preemptible symbol `{name}`")));
        }
        let (id, merged) = self
            .declarations
            .declare_data(name, linkage, writable, false)?;
        self.note_symbol(
            false,
            id.as_u32(),
            name,
            SymbolKind::Data { writable },
            merged,
        )?;
        Ok(id)
    }

    /// A record names every symbol; code generation declares none
    /// anonymously.
    fn declare_anonymous_data(&mut self, _writable: bool, _tls: bool) -> ModuleResult<DataId> {
        Err(self.unsupported("an anonymous data object".into()))
    }

    /// Code generation defines bytes (`define_with_stats`); a record never
    /// compiles.
    fn define_function_with_control_plane(
        &mut self,
        func: FuncId,
        _ctx: &mut cranelift_codegen::Context,
        _ctrl_plane: &mut ControlPlane,
    ) -> ModuleResult<()> {
        let name = self
            .funcs
            .get(usize::try_from(func.as_u32()).unwrap_or(usize::MAX))
            .map_or_else(|| func.to_string(), |&s| self.symbol_name(s));
        Err(self.unsupported(format!("a function compiled by the module (`{name}`)")))
    }

    fn define_function_bytes(
        &mut self,
        func: FuncId,
        alignment: u64,
        bytes: &[u8],
        relocs: &[ModuleReloc],
    ) -> ModuleResult<()> {
        let Some(&symbol) = self
            .funcs
            .get(usize::try_from(func.as_u32()).unwrap_or(usize::MAX))
        else {
            return Err(ModuleError::Undeclared(func.to_string()));
        };
        let mut recorded = Vec::with_capacity(relocs.len());
        for reloc in relocs {
            let Some(target) = self.target(&reloc.name) else {
                let what = format!(
                    "the relocation to `{}` in `{}`",
                    reloc.name,
                    self.symbol_name(symbol)
                );
                return Err(self.unsupported(what));
            };
            if reloc_code(reloc.kind).is_none() {
                let what = format!(
                    "the `{:?}` relocation in `{}`",
                    reloc.kind,
                    self.symbol_name(symbol)
                );
                return Err(self.unsupported(what));
            }
            recorded.push(RecordReloc {
                offset: reloc.offset,
                kind: reloc.kind,
                symbol: target,
                addend: reloc.addend,
            });
        }
        self.define_symbol(symbol)?;
        if let Some(at) = usize::try_from(symbol)
            .ok()
            .and_then(|symbol| self.function_of.get_mut(symbol))
        {
            *at = Some(self.functions.len());
        }
        self.debug.push(FunctionDebug::default());
        self.unwind.push(Vec::new());
        self.functions.push(RecordFunction {
            symbol,
            align: alignment,
            bytes: bytes.to_vec(),
            relocs: recorded,
            positions: Vec::new(),
        });
        Ok(())
    }

    fn define_data(&mut self, data: DataId, desc: &DataDescription) -> ModuleResult<()> {
        let Some(&symbol) = self
            .datas
            .get(usize::try_from(data.as_u32()).unwrap_or(usize::MAX))
        else {
            return Err(ModuleError::Undeclared(data.to_string()));
        };
        let name = self.symbol_name(symbol);
        if desc.custom_section.is_some() || desc.used {
            return Err(self.unsupported(format!("the custom section or `used` flag of `{name}`")));
        }
        let mut relocs = Vec::with_capacity(
            desc.function_relocs
                .len()
                .saturating_add(desc.data_relocs.len()),
        );
        for &(offset, func_ref) in &desc.function_relocs {
            let target = desc
                .function_decls
                .get(func_ref)
                .and_then(|target| self.target(target));
            let Some(target) = target else {
                return Err(self.unsupported(format!("a function relocation in `{name}`")));
            };
            relocs.push(RecordDataReloc {
                offset,
                symbol: target,
                addend: 0,
            });
        }
        for &(offset, gv, addend) in &desc.data_relocs {
            let target = desc
                .data_decls
                .get(gv)
                .and_then(|target| self.target(target));
            let Some(target) = target else {
                return Err(self.unsupported(format!("a data relocation in `{name}`")));
            };
            relocs.push(RecordDataReloc {
                offset,
                symbol: target,
                addend,
            });
        }
        let contents = match &desc.init {
            Init::Uninitialized => {
                return Err(self.unsupported(format!("the uninitialized object `{name}`")));
            }
            Init::Bytes { contents } => RecordContents::Bytes(contents.to_vec()),
            // An object format cannot relocate into zero-fill: an object
            // with relocations keeps its zeros as bytes.
            Init::Zeros { size } if !relocs.is_empty() => RecordContents::Bytes(vec![0; *size]),
            Init::Zeros { size } => RecordContents::Zeros(
                u64::try_from(*size)
                    .map_err(|_| self.unsupported(format!("the size of `{name}`")))?,
            ),
        };
        self.define_symbol(symbol)?;
        self.data.push(RecordData {
            symbol,
            align: desc.align,
            contents,
            relocs,
        });
        Ok(())
    }
}

/// `unit` compiled alone ([`crate::compile_unit`]) into a fresh recording
/// module for `isa`, with its module record (D-919), captured (D-914):
/// `cb$mod$<path>` for a code unit and `cb$mod$test$<path>` for a tests
/// unit (D-1107, as D-572 names tests' symbols), each
/// read-only and `Hidden` (D-917).
///
/// # Errors
///
/// [`RecordError::Unsupported`] for an entries unit, which is never
/// cached (D-964) and gets no module record; where its code goes is the
/// program object's concern (N4). [`RecordError::Codegen`] if code
/// generation fails, and [`RecordError::Undefined`] or
/// [`RecordError::Unsupported`] if the record cannot be finished.
pub fn record_unit(
    isa: OwnedTargetIsa,
    unit: &cheby_mir::MirModule,
    ucx: &crate::UnitCx<'_>,
    opts: &crate::CodegenOptions,
) -> Result<CodeRecord, RecordError> {
    if unit.unit == cheby_mir::UnitKind::Entries {
        return Err(RecordError::Unsupported(
            "the entries unit, which is never cached (D-964)".into(),
        ));
    }
    crate::jit_unit::record_with(isa, unit, ucx, None, opts).map(|compiled| compiled.record)
}

/// `unit` compiled alone into a fresh recording module: its module record
/// for a code or tests unit (none for an entries unit, D-1107), its
/// source positions (D-938), and what [`crate::jit_unit::record_for_jit`]
/// gives besides the record.
pub(crate) fn record_into(
    mut module: RecordingModule,
    unit: &cheby_mir::MirModule,
    ucx: &crate::UnitCx<'_>,
    seed: Option<&crate::jit_unit::Seed>,
    opts: &crate::CodegenOptions,
) -> Result<(CodeRecord, RecordedUnit), RecordError> {
    let name = match unit.unit {
        cheby_mir::UnitKind::Code(_) => Some(crate::mangle::module_record(&unit.path)),
        cheby_mir::UnitKind::Tests(_) => Some(crate::mangle::tests_module_record(&unit.path)),
        cheby_mir::UnitKind::Entries => None,
    };
    module.set_profile(opts.profile);
    let (code, parts) = crate::unit::compile_unit_with(&mut module, unit, ucx, seed, opts)?;
    if let Some(name) = &name {
        crate::modrec::define_unit(&mut module, name, &code)?;
    }
    // D-938: the rows of each function, and the unit's file once, when it
    // has any. A unit whose file has no diagnostic path (D-421; a file
    // outside the package would show an absolute one) keeps no rows, so no
    // absolute path reaches a record.
    if let Some(source) = unit.source.as_deref().filter(|s| is_diagnostic_path(s)) {
        let mut any = false;
        for defined in &code.defined {
            if !defined.positions.is_empty() {
                any = true;
                module.set_positions(defined.id, defined.positions.clone())?;
            }
            // D-2645, D-2646: what full debug info adds to the rows.
            if !defined.debug.is_empty() {
                any = true;
                module.set_debug(defined.id, defined.debug.clone())?;
            }
        }
        if any {
            module.set_source(Some(source));
        }
    }
    // D-3210: every function's, with a source or without.
    for defined in &code.defined {
        if !defined.unwind.is_empty() {
            module.set_unwind(defined.id, defined.unwind.clone())?;
        }
    }
    let mut index = crate::jit_unit::index_of(&module, &parts)?;
    if name.is_some() {
        index.externals = code.externals.iter().map(|external| external.def).collect();
    }
    let record = module.finish()?;
    Ok((
        record,
        RecordedUnit {
            index,
            clif: code.clif,
            stats: code.stats,
        },
    ))
}

/// What [`record_into`] gives besides the record.
pub(crate) struct RecordedUnit {
    pub(crate) index: crate::jit_unit::UnitIndex,
    pub(crate) clif: Vec<String>,
    pub(crate) stats: crate::DefineStats,
}

/// The code of a relocation kind in the encoding, `None` for a kind a
/// record does not hold.
#[must_use]
pub fn reloc_code(kind: Reloc) -> Option<u8> {
    RECORD_RELOCS
        .iter()
        .find(|&&(_, k)| k == kind)
        .map(|&(code, _)| code)
}

/// The relocation kind of `code`.
fn reloc_kind(code: u8) -> Option<Reloc> {
    RECORD_RELOCS
        .iter()
        .find(|&&(c, _)| c == code)
        .map(|&(_, kind)| kind)
}

/// The bytes a relocation of `kind` patches.
#[must_use]
pub const fn reloc_width(kind: Reloc) -> u64 {
    match kind {
        Reloc::Abs8 => 8,
        Reloc::Abs4
        | Reloc::X86PCRel4
        | Reloc::X86CallPCRel4
        | Reloc::X86CallPLTRel4
        | Reloc::X86GOTPCRel4
        | Reloc::X86SecRel
        | Reloc::Arm32Call
        | Reloc::Arm64Call
        | Reloc::S390xPCRel32Dbl
        | Reloc::S390xPLTRel32Dbl
        | Reloc::ElfX86_64TlsGd
        | Reloc::MachOX86_64Tlv
        | Reloc::MachOAarch64TlsAdrPage21
        | Reloc::MachOAarch64TlsAdrPageOff12
        | Reloc::Aarch64TlsDescAdrPage21
        | Reloc::Aarch64TlsDescLd64Lo12
        | Reloc::Aarch64TlsDescAddLo12
        | Reloc::Aarch64TlsDescCall
        | Reloc::Aarch64AdrGotPage21
        | Reloc::Aarch64AdrPrelPgHi21
        | Reloc::Aarch64AddAbsLo12Nc
        | Reloc::Aarch64Ld64GotLo12Nc
        | Reloc::RiscvCallPlt
        | Reloc::RiscvTlsGdHi20
        | Reloc::RiscvPCRelLo12I
        | Reloc::RiscvGotHi20
        | Reloc::RiscvPCRelHi20
        | Reloc::S390xTlsGd64
        | Reloc::S390xTlsGdCall
        | Reloc::PulleyPcRel
        | Reloc::PulleyCallIndirectHost => 4,
    }
}

impl CodeRecord {
    /// Whether the record defines `name`: a symbol of linkage `Local`,
    /// `Hidden` or `Export`.
    #[must_use]
    pub fn defines(&self, name: &str) -> bool {
        self.symbol(name).is_some_and(|s| s.linkage.is_defined())
    }

    /// The symbol named `name`.
    #[must_use]
    pub fn symbol(&self, name: &str) -> Option<&RecordSymbol> {
        self.symbols.iter().find(|s| s.name == name)
    }

    /// The symbol at `index`.
    #[must_use]
    pub fn symbol_at(&self, index: u32) -> Option<&RecordSymbol> {
        self.symbols.get(usize::try_from(index).ok()?)
    }

    /// Checks what [`CodeRecord::decode`] and replay rely on: names are
    /// unique and hold no NUL, every index names a symbol of the right
    /// kind, alignments are powers of two no larger than [`MAX_ALIGN`],
    /// every relocation fits its object and has a kind of
    /// [`RECORD_RELOCS`], a zero-filled object has no relocations, and
    /// every symbol of linkage `Local`, `Hidden` or `Export` is defined
    /// exactly once and no import is.
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] naming the first problem, or
    /// [`RecordError::Undefined`] naming a symbol never defined.
    pub fn check(&self) -> Result<(), RecordError> {
        let mut names = std::collections::HashSet::with_capacity(self.symbols.len());
        for symbol in &self.symbols {
            if symbol.name.is_empty() || symbol.name.contains('\0') {
                return Err(RecordError::Malformed("an empty name or one with a NUL"));
            }
            if !names.insert(symbol.name.as_str()) {
                return Err(RecordError::Malformed("two symbols of one name"));
            }
        }
        let mut defined = vec![false; self.symbols.len()];
        let mut define = |symbol: u32, function: bool| -> Result<(), RecordError> {
            let index = usize::try_from(symbol)
                .map_err(|_| RecordError::Malformed("a symbol index out of range"))?;
            let entry = self
                .symbols
                .get(index)
                .ok_or(RecordError::Malformed("a symbol index out of range"))?;
            if (entry.kind == SymbolKind::Function) != function {
                return Err(RecordError::Malformed("a definition of the wrong kind"));
            }
            if !entry.linkage.is_defined() {
                return Err(RecordError::Malformed("a definition of an import"));
            }
            match defined.get_mut(index) {
                Some(seen) if !*seen => *seen = true,
                _ => return Err(RecordError::Malformed("a symbol defined twice")),
            }
            Ok(())
        };
        for function in &self.functions {
            define(function.symbol, true)?;
            if !function.align.is_power_of_two() {
                return Err(RecordError::Malformed("an alignment not a power of two"));
            }
            if function.align > MAX_ALIGN {
                return Err(RecordError::Malformed("an alignment too large"));
            }
            let len = u64::try_from(function.bytes.len()).unwrap_or(u64::MAX);
            if u32::try_from(len).is_err() {
                return Err(RecordError::Malformed("a function longer than 4 GiB"));
            }
            for reloc in &function.relocs {
                if reloc_code(reloc.kind).is_none() {
                    return Err(RecordError::Malformed("an unknown relocation kind"));
                }
                self.check_target(reloc.symbol)?;
                let end = u64::from(reloc.offset).checked_add(reloc_width(reloc.kind));
                if end.is_none_or(|end| end > len) {
                    return Err(RecordError::Malformed("a relocation outside its function"));
                }
            }
        }
        for object in &self.data {
            define(object.symbol, false)?;
            if object.align.is_some_and(|a| !a.is_power_of_two()) {
                return Err(RecordError::Malformed("an alignment not a power of two"));
            }
            if object.align.is_some_and(|a| a > MAX_ALIGN) {
                return Err(RecordError::Malformed("an alignment too large"));
            }
            let size = object.contents.size();
            if u32::try_from(size).is_err() {
                return Err(RecordError::Malformed("a data object larger than 4 GiB"));
            }
            if matches!(object.contents, RecordContents::Zeros(_)) && !object.relocs.is_empty() {
                return Err(RecordError::Malformed("a relocation in zero-filled data"));
            }
            for reloc in &object.relocs {
                self.check_target(reloc.symbol)?;
                let end = u64::from(reloc.offset).checked_add(POINTER_BYTES);
                if end.is_none_or(|end| end > size) {
                    return Err(RecordError::Malformed("a relocation outside its object"));
                }
            }
        }
        for (symbol, defined) in self.symbols.iter().zip(&defined) {
            if symbol.linkage.is_defined() && !defined {
                return Err(RecordError::Undefined(symbol.name.clone()));
            }
        }
        self.check_positions()
    }

    /// Checks the positions (D-938): the source, when named, is a
    /// relative `/`-separated path (D-421), never absolute; a record whose
    /// functions have rows names one; and each function's rows have
    /// strictly increasing offsets inside its code, and lines and columns
    /// from 1.
    fn check_positions(&self) -> Result<(), RecordError> {
        if let Some(source) = &self.source
            && !is_diagnostic_path(source)
        {
            return Err(RecordError::Malformed(
                "a source that is not a relative diagnostic path",
            ));
        }
        for function in &self.functions {
            if function.positions.is_empty() {
                continue;
            }
            if self.source.is_none() {
                return Err(RecordError::Malformed("positions without a source"));
            }
            let len = u64::try_from(function.bytes.len()).unwrap_or(u64::MAX);
            let mut last: Option<u32> = None;
            for row in &function.positions {
                if last.is_some_and(|l| row.offset <= l) || u64::from(row.offset) >= len {
                    return Err(RecordError::Malformed(
                        "a source row out of order or outside its function",
                    ));
                }
                if row.line == 0 || row.column == 0 {
                    return Err(RecordError::Malformed("a source row at line or column 0"));
                }
                last = Some(row.offset);
            }
        }
        if !self.debug.is_empty() && self.source.is_none() {
            return Err(RecordError::Malformed("debug info without a source"));
        }
        Ok(())
    }

    /// The debug info of each function (D-2645, D-2646), in the order of
    /// [`CodeRecord::functions`], read and checked here and not by
    /// [`CodeRecord::decode`] (D-3103). Never panics (D-422).
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] when it is not what
    /// [`RecordDebug::of`] writes for the record's functions, or does not
    /// fit their code.
    pub fn function_debug(&self) -> Result<Vec<FunctionDebug>, RecordError> {
        if self.debug.is_empty() {
            return Ok(vec![FunctionDebug::default(); self.functions.len()]);
        }
        let mut input = Reader(&self.debug.0);
        let mut out = Vec::with_capacity(self.functions.len());
        for _ in &self.functions {
            out.push(input.debug()?);
        }
        if !input.0.is_empty() {
            return Err(RecordError::Malformed("bytes after the debug info"));
        }
        self.check_debug(&out)?;
        Ok(out)
    }

    /// The unwind data of each function for Windows (D-3210), in the order
    /// of [`CodeRecord::functions`], empty for a function without any, read
    /// and checked here and not by [`CodeRecord::decode`]. Never panics
    /// (D-422).
    ///
    /// # Errors
    ///
    /// [`RecordError::Malformed`] when it is not what [`RecordUnwind::of`]
    /// writes for the record's functions.
    pub fn function_unwind(&self) -> Result<Vec<&[u8]>, RecordError> {
        if self.unwind.is_empty() {
            return Ok(vec![&[]; self.functions.len()]);
        }
        let mut input = Reader(&self.unwind.0);
        let mut out = Vec::with_capacity(self.functions.len());
        for _ in &self.functions {
            let unwind = input.blob()?;
            if !unwind.len().is_multiple_of(4) {
                return Err(RecordError::Malformed("unwind data of an odd length"));
            }
            out.push(unwind);
        }
        if !input.0.is_empty() {
            return Err(RecordError::Malformed("bytes after the unwind data"));
        }
        Ok(out)
    }

    /// Checks the debug info `debug` of each function against its code
    /// ([`check_debug`]).
    fn check_debug(&self, debug: &[FunctionDebug]) -> Result<(), RecordError> {
        self.functions
            .iter()
            .zip(debug)
            .try_for_each(|(function, debug)| {
                check_debug(debug, function.bytes.len())?;
                let known = debug
                    .vars
                    .iter()
                    .flat_map(|v| &v.ranges)
                    .all(|r| match r.loc {
                        VarLoc::Object(symbol) | VarLoc::Word(symbol) => self
                            .symbol_at(symbol)
                            .is_some_and(|s| matches!(s.kind, SymbolKind::Data { .. })),
                        VarLoc::Reg(_) | VarLoc::Frame(_) | VarLoc::Const(_) => true,
                    });
                if known {
                    Ok(())
                } else {
                    Err(RecordError::Malformed("a variable in an unknown object"))
                }
            })
    }

    fn check_target(&self, symbol: u32) -> Result<(), RecordError> {
        self.symbol_at(symbol)
            .map(|_| ())
            .ok_or(RecordError::Malformed("a relocation to an unknown symbol"))
    }

    /// The record's bytes in the encoding of the module documentation,
    /// fixed by declaration and definition order (D-264).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        out.bytes(&MAGIC);
        out.u32(RECORD_VERSION);
        out.u8(profile_code(self.profile));
        match &self.source {
            None => out.u8(0),
            Some(source) => {
                out.u8(1);
                out.blob(source.as_bytes());
            }
        }
        out.count(self.symbols.len());
        for symbol in &self.symbols {
            out.u8(symbol.kind.code());
            out.u8(symbol.linkage.code());
            out.blob(symbol.name.as_bytes());
        }
        out.count(self.functions.len());
        for function in &self.functions {
            out.u32(function.symbol);
            out.u64(function.align);
            out.blob(&function.bytes);
            out.count(function.relocs.len());
            for reloc in &function.relocs {
                out.u32(reloc.offset);
                out.u8(reloc_code(reloc.kind).unwrap_or(0));
                out.u32(reloc.symbol);
                out.i64(reloc.addend);
            }
            out.rows(&function.positions);
        }
        out.count(self.data.len());
        for object in &self.data {
            out.u32(object.symbol);
            out.u64(object.align.unwrap_or(0));
            match &object.contents {
                RecordContents::Bytes(bytes) => {
                    out.u8(0);
                    out.blob(bytes);
                }
                RecordContents::Zeros(size) => {
                    out.u8(1);
                    out.u64(*size);
                }
            }
            out.count(object.relocs.len());
            for reloc in &object.relocs {
                out.u32(reloc.offset);
                out.u32(reloc.symbol);
                out.i64(reloc.addend);
            }
        }
        out.blob(&self.debug.0);
        out.blob(&self.unwind.0);
        out.0
    }

    /// Reads a record [`CodeRecord::encode`] wrote. Never panics (D-422).
    ///
    /// # Errors
    ///
    /// [`RecordError::Version`] for a record of another version, and
    /// [`RecordError::Malformed`] or [`RecordError::Undefined`] for bytes
    /// that are not a well-formed record of this version.
    pub fn decode(bytes: &[u8]) -> Result<Self, RecordError> {
        let mut input = Reader(bytes);
        if input.take(MAGIC.len())? != MAGIC {
            return Err(RecordError::Malformed("not a code record"));
        }
        let version = input.u32()?;
        if version != RECORD_VERSION {
            return Err(RecordError::Version(version));
        }
        let profile = profile_of(input.u8()?)?;
        let source = match input.u8()? {
            0 => None,
            1 => Some(
                std::str::from_utf8(input.blob()?)
                    .map_err(|_| RecordError::Malformed("a source that is not UTF-8"))?
                    .to_owned(),
            ),
            _ => return Err(RecordError::Malformed("an unknown kind of source")),
        };
        let mut symbols = Vec::new();
        for _ in 0..input.u32()? {
            let kind = SymbolKind::from_code(input.u8()?)
                .ok_or(RecordError::Malformed("an unknown symbol kind"))?;
            let linkage = SymbolLinkage::from_code(input.u8()?)
                .ok_or(RecordError::Malformed("an unknown linkage"))?;
            let name = std::str::from_utf8(input.blob()?)
                .map_err(|_| RecordError::Malformed("a name that is not UTF-8"))?
                .to_owned();
            symbols.push(RecordSymbol {
                name,
                kind,
                linkage,
            });
        }
        let mut functions = Vec::new();
        for _ in 0..input.u32()? {
            let symbol = input.u32()?;
            let align = input.u64()?;
            let code = input.blob()?.to_vec();
            let mut relocs = Vec::new();
            for _ in 0..input.u32()? {
                let offset = input.u32()?;
                let kind = reloc_kind(input.u8()?)
                    .ok_or(RecordError::Malformed("an unknown relocation kind"))?;
                relocs.push(RecordReloc {
                    offset,
                    kind,
                    symbol: input.u32()?,
                    addend: input.i64()?,
                });
            }
            let positions = input.rows()?;
            functions.push(RecordFunction {
                symbol,
                align,
                bytes: code,
                relocs,
                positions,
            });
        }
        let mut data = Vec::new();
        for _ in 0..input.u32()? {
            data.push(input.data()?);
        }
        let debug = RecordDebug(input.blob()?.to_vec());
        let unwind = RecordUnwind(input.blob()?.to_vec());
        if !input.0.is_empty() {
            return Err(RecordError::Malformed("bytes after the record"));
        }
        let record = Self {
            symbols,
            functions,
            data,
            source,
            profile,
            debug,
            unwind,
        };
        record.check()?;
        Ok(record)
    }
}

/// A profile's code in the encoding: 0 debug, 1 release.
const fn profile_code(profile: cheby_mir::Profile) -> u8 {
    match profile {
        cheby_mir::Profile::Debug => 0,
        cheby_mir::Profile::Release => 1,
    }
}

/// The profile of the code `code` ([`profile_code`]).
const fn profile_of(code: u8) -> Result<cheby_mir::Profile, RecordError> {
    match code {
        0 => Ok(cheby_mir::Profile::Debug),
        1 => Ok(cheby_mir::Profile::Release),
        _ => Err(RecordError::Malformed("an unknown profile")),
    }
}

/// Checks a function's debug info (D-2645, D-2646) against its code of
/// `len` bytes: each scope's parent comes before it, the scope rows have
/// strictly increasing offsets inside the code and name known scopes,
/// and each variable's ranges are non-empty, apart, in order and inside
/// the code.
fn check_debug(debug: &FunctionDebug, len: usize) -> Result<(), RecordError> {
    let len = u64::try_from(len).unwrap_or(u64::MAX);
    for (n, scope) in debug.scopes.iter().enumerate() {
        if u64::from(scope.parent) > u64::try_from(n).unwrap_or(u64::MAX) {
            return Err(RecordError::Malformed("an inline scope before its parent"));
        }
    }
    let scopes = u64::try_from(debug.scopes.len()).unwrap_or(u64::MAX);
    let mut last: Option<u32> = None;
    for &(offset, scope) in &debug.scope_rows {
        if last.is_some_and(|l| offset <= l) || u64::from(offset) >= len {
            return Err(RecordError::Malformed(
                "a scope row out of order or outside its function",
            ));
        }
        if u64::from(scope) > scopes {
            return Err(RecordError::Malformed("a scope row of an unknown scope"));
        }
        last = Some(offset);
    }
    for var in &debug.vars {
        let mut end = 0_u32;
        for range in &var.ranges {
            if range.start < end || range.start >= range.end || u64::from(range.end) > len {
                return Err(RecordError::Malformed(
                    "a variable's range out of order or outside its function",
                ));
            }
            end = range.end;
        }
    }
    Ok(())
}

/// A representation's code in the encoding of a variable (D-2646).
const fn repr_code(repr: Repr) -> u8 {
    match repr {
        Repr::Value => 0,
        Repr::Int => 1,
        Repr::Float => 2,
        Repr::Bool => 3,
        Repr::I8 => 4,
        Repr::I16 => 5,
        Repr::I32 => 6,
        Repr::I64 => 7,
        Repr::U8 => 8,
        Repr::U16 => 9,
        Repr::U32 => 10,
        Repr::U64 => 11,
        Repr::F32 => 12,
    }
}

/// The representation of the code `code` ([`repr_code`]).
const fn repr_of_code(code: u8) -> Option<Repr> {
    Some(match code {
        0 => Repr::Value,
        1 => Repr::Int,
        2 => Repr::Float,
        3 => Repr::Bool,
        4 => Repr::I8,
        5 => Repr::I16,
        6 => Repr::I32,
        7 => Repr::I64,
        8 => Repr::U8,
        9 => Repr::U16,
        10 => Repr::U32,
        11 => Repr::U64,
        12 => Repr::F32,
        _ => return None,
    })
}

/// Whether `path` is a diagnostic path a record may name (D-421, D-938):
/// relative, `/`-separated, without empty, `.` or `..` components, a NUL
/// or a backslash, and with no drive or root, so no absolute path of the
/// machine that compiled it reaches a record or a line table.
#[must_use]
pub fn is_diagnostic_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\0', '\\', ':'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// `n` zigzag-encoded: `2n` for `n >= 0`, `-2n - 1` otherwise.
const fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)).cast_unsigned()
}

/// The number [`zigzag`] encoded as `z`.
const fn unzigzag(z: u64) -> i64 {
    (z >> 1).cast_signed() ^ 0_i64.wrapping_sub((z & 1).cast_signed())
}

/// The encoder's output.
struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn i64(&mut self, value: i64) {
        self.bytes(&value.to_le_bytes());
    }

    /// A count of a record's table. [`CodeRecord::check`] bounds what a
    /// record holds well below 4 Gi entries; a larger count saturates and
    /// the result fails to decode.
    fn count(&mut self, count: usize) {
        self.u32(u32::try_from(count).unwrap_or(u32::MAX));
    }

    /// Length-prefixed bytes.
    fn blob(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.bytes(bytes);
    }

    /// A function's source rows (module documentation): the count, then
    /// each row relative to the one before.
    fn rows(&mut self, rows: &[SourceRow]) {
        self.count(rows.len());
        let (mut offset, mut line) = (0_u32, 1_u32);
        for row in rows {
            self.uleb(u64::from(row.offset.wrapping_sub(offset)));
            self.uleb(zigzag(i64::from(row.line).wrapping_sub(i64::from(line))));
            self.uleb(u64::from(row.column));
            (offset, line) = (row.offset, row.line);
        }
    }

    /// A function's debug info (module documentation).
    fn debug(&mut self, debug: &FunctionDebug) {
        self.count(debug.scopes.len());
        for scope in &debug.scopes {
            self.blob(scope.name.as_bytes());
            self.uleb(u64::from(scope.parent));
            match &scope.call {
                None => self.u8(0),
                Some(call) => {
                    self.u8(1);
                    self.blob(call.as_bytes());
                }
            }
            self.u8(u8::from(scope.tail));
        }
        self.count(debug.scope_rows.len());
        let mut offset = 0_u32;
        for &(at, scope) in &debug.scope_rows {
            self.uleb(u64::from(at.wrapping_sub(offset)));
            self.uleb(u64::from(scope));
            offset = at;
        }
        self.count(debug.vars.len());
        for var in &debug.vars {
            self.blob(var.name.as_bytes());
            self.blob(var.ty.as_bytes());
            self.u8(repr_code(var.repr));
            self.u8(u8::from(var.param));
            self.count(var.ranges.len());
            for range in &var.ranges {
                self.uleb(u64::from(range.start));
                self.uleb(u64::from(range.end.wrapping_sub(range.start)));
                match range.loc {
                    VarLoc::Reg(reg) => {
                        self.u8(0);
                        self.uleb(u64::from(reg));
                    }
                    VarLoc::Frame(offset) => {
                        self.u8(1);
                        self.uleb(zigzag(offset));
                    }
                    VarLoc::Const(bits) => {
                        self.u8(2);
                        self.uleb(bits);
                    }
                    VarLoc::Object(symbol) => {
                        self.u8(3);
                        self.uleb(u64::from(symbol));
                    }
                    VarLoc::Word(symbol) => {
                        self.u8(4);
                        self.uleb(u64::from(symbol));
                    }
                }
            }
        }
    }

    /// `value` as unsigned LEB128, in its shortest form.
    fn uleb(&mut self, mut value: u64) {
        loop {
            let low = u8::try_from(value & 0x7f).unwrap_or(0);
            value >>= 7;
            if value == 0 {
                self.u8(low);
                return;
            }
            self.u8(low | 0x80);
        }
    }
}

/// The decoder's input: what remains.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// One data object.
    fn data(&mut self) -> Result<RecordData, RecordError> {
        let symbol = self.u32()?;
        let align = match self.u64()? {
            0 => None,
            align => Some(align),
        };
        let contents = match self.u8()? {
            0 => RecordContents::Bytes(self.blob()?.to_vec()),
            1 => RecordContents::Zeros(self.u64()?),
            _ => return Err(RecordError::Malformed("an unknown kind of contents")),
        };
        let mut relocs = Vec::new();
        for _ in 0..self.u32()? {
            relocs.push(RecordDataReloc {
                offset: self.u32()?,
                symbol: self.u32()?,
                addend: self.i64()?,
            });
        }
        Ok(RecordData {
            symbol,
            align,
            contents,
            relocs,
        })
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], RecordError> {
        if len > self.0.len() {
            return Err(RecordError::Malformed("the record ends early"));
        }
        let (head, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], RecordError> {
        let bytes = self.take(N)?;
        bytes
            .try_into()
            .map_err(|_| RecordError::Malformed("the record ends early"))
    }

    fn u8(&mut self) -> Result<u8, RecordError> {
        Ok(u8::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, RecordError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, RecordError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn i64(&mut self) -> Result<i64, RecordError> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    /// Length-prefixed bytes, the length checked against what remains.
    fn blob(&mut self) -> Result<&'a [u8], RecordError> {
        let len = usize::try_from(self.u32()?)
            .map_err(|_| RecordError::Malformed("a length out of range"))?;
        self.take(len)
    }

    /// A function's source rows, as [`Writer::rows`] writes them; a row
    /// out of range is malformed ([`CodeRecord::check`] checks the rest).
    fn rows(&mut self) -> Result<Vec<SourceRow>, RecordError> {
        let mut rows = Vec::new();
        let (mut offset, mut line) = (0_u32, 1_u32);
        for _ in 0..self.u32()? {
            let too_large = || RecordError::Malformed("a source row out of range");
            offset = u32::try_from(self.uleb()?)
                .ok()
                .and_then(|step| offset.checked_add(step))
                .ok_or_else(too_large)?;
            line = i64::from(line)
                .checked_add(unzigzag(self.uleb()?))
                .and_then(|l| u32::try_from(l).ok())
                .ok_or_else(too_large)?;
            let column = u32::try_from(self.uleb()?).map_err(|_| too_large())?;
            rows.push(SourceRow {
                offset,
                line,
                column,
            });
        }
        Ok(rows)
    }

    /// A function's debug info, as [`Writer::debug`] writes it; a number
    /// out of range is malformed ([`check_debug`] checks the rest).
    fn debug(&mut self) -> Result<FunctionDebug, RecordError> {
        let too_large = || RecordError::Malformed("debug info out of range");
        let mut scopes = Vec::new();
        for _ in 0..self.u32()? {
            let name = self.text()?;
            let parent = u32::try_from(self.uleb()?).map_err(|_| too_large())?;
            let call = match self.u8()? {
                0 => None,
                1 => Some(self.text()?),
                _ => return Err(RecordError::Malformed("an unknown kind of call location")),
            };
            let tail = match self.u8()? {
                0 => false,
                1 => true,
                _ => return Err(RecordError::Malformed("unknown flags of an inline scope")),
            };
            scopes.push(RecordScope {
                name,
                parent,
                call,
                tail,
            });
        }
        let mut scope_rows = Vec::new();
        let mut offset = 0_u32;
        for _ in 0..self.u32()? {
            offset = u32::try_from(self.uleb()?)
                .ok()
                .and_then(|step| offset.checked_add(step))
                .ok_or_else(too_large)?;
            let scope = u32::try_from(self.uleb()?).map_err(|_| too_large())?;
            scope_rows.push((offset, scope));
        }
        let mut vars = Vec::new();
        for _ in 0..self.u32()? {
            let name = self.text()?;
            let ty = self.text()?;
            let repr = repr_of_code(self.u8()?).ok_or(RecordError::Malformed(
                "an unknown representation of a variable",
            ))?;
            let param = match self.u8()? {
                0 => false,
                1 => true,
                _ => return Err(RecordError::Malformed("unknown flags of a variable")),
            };
            let mut ranges = Vec::new();
            for _ in 0..self.u32()? {
                let start = u32::try_from(self.uleb()?).map_err(|_| too_large())?;
                let end = u32::try_from(self.uleb()?)
                    .ok()
                    .and_then(|len| start.checked_add(len))
                    .ok_or_else(too_large)?;
                let loc = match self.u8()? {
                    0 => VarLoc::Reg(u16::try_from(self.uleb()?).map_err(|_| too_large())?),
                    1 => VarLoc::Frame(unzigzag(self.uleb()?)),
                    2 => VarLoc::Const(self.uleb()?),
                    3 => VarLoc::Object(u32::try_from(self.uleb()?).map_err(|_| too_large())?),
                    4 => VarLoc::Word(u32::try_from(self.uleb()?).map_err(|_| too_large())?),
                    _ => {
                        return Err(RecordError::Malformed(
                            "an unknown kind of variable location",
                        ));
                    }
                };
                ranges.push(VarRange { start, end, loc });
            }
            vars.push(RecordVar {
                name,
                ty,
                repr,
                param,
                ranges,
            });
        }
        Ok(FunctionDebug {
            scopes,
            scope_rows,
            vars,
        })
    }

    /// Length-prefixed UTF-8 text.
    fn text(&mut self) -> Result<String, RecordError> {
        std::str::from_utf8(self.blob()?)
            .map(str::to_owned)
            .map_err(|_| RecordError::Malformed("debug info that is not UTF-8"))
    }

    /// An unsigned LEB128 number in its shortest form (what
    /// [`Writer::uleb`] writes), so that a record re-encodes to its bytes;
    /// a longer form or one beyond 64 bits is malformed.
    fn uleb(&mut self) -> Result<u64, RecordError> {
        let bad = RecordError::Malformed("a number not in its shortest LEB128 form");
        let mut value = 0_u64;
        for shift in (0_u32..64).step_by(7) {
            let byte = self.u8()?;
            let low = u64::from(byte & 0x7f);
            if shift == 63 && low > 1 {
                return Err(bad);
            }
            value |= low << shift;
            if byte & 0x80 == 0 {
                // A last byte of 0 after another is a longer form.
                return if byte == 0 && shift > 0 {
                    Err(bad)
                } else {
                    Ok(value)
                };
            }
        }
        Err(bad)
    }
}
