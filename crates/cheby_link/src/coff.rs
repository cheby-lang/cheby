//! COFF objects for Windows (D-935, D-3160): a code record written as one
//! object that `lld-link` and `link.exe` take.
//!
//! `cranelift_object` gives neither what the linker needs to drop an
//! unreached function nor arm64's page relocations, so this module writes a
//! record with the `object` crate itself. [`crate::object::replay`] calls
//! [`module`] for a module's record, and `crate::program` calls [`program`]
//! for the program object, which it builds as a record first.
//!
//! - `/opt:ref` drops only COMDAT sections, so each function and each data
//!   object of a module has a section of its own, a COMDAT that refuses a
//!   second definition of its name.
//! - A function's `FunctionEntry` ([`crate::gc`]) goes into a section
//!   `.cbfns$m` that is associative to its function's, and its call sites
//!   into an associative `.rdata`: the linker keeps them exactly while it
//!   keeps the function. It joins the sections of one name before the `$`,
//!   sorted by what follows, so the entries of all modules lie between the
//!   program object's `.cbfns$a` and `.cbfns$z`. Each entry's `pad` word
//!   holds its record's [`crate::gc::tag`], as on Mach-O.
//! - A linker that meets a symbol of a COMDAT before the symbol of its
//!   section does not take it as the leader. So a section's symbol comes
//!   right before the name it defines.
//! - A linker reports an undefined symbol that nothing refers to. So an
//!   import of the record that no relocation names is left out.
//! - An object's header counts its sections in 16 bits. A module that needs
//!   more gets one section per kind, and the linker drops nothing of it.
//!
//! - A function with unwind data (D-3210) has it in an `.xdata`, and an entry
//!   that names the function and the data in a `.pdata`, both associative to
//!   its section. The linker sorts the entries into the table by which
//!   Windows finds the caller of a frame.
//! - A Windows executable's debug info is `CodeView`, not DWARF (D-2480,
//!   [`crate::codeview`]). What it says of a function is a `.debug$S` that is
//!   associative to the function's section too, and so is the `.rdata` with
//!   the values of its variables that are constants (D-3227).

use object::write::{
    Comdat, ComdatId, Object, Relocation, SectionId, StandardSection, Symbol, SymbolId,
    SymbolSection,
};
use object::{
    Architecture, BinaryFormat, ComdatKind, Endianness, RelocationEncoding, RelocationFlags,
    RelocationKind, SectionKind, SymbolFlags, SymbolKind as ObjSymbolKind, SymbolScope, pe,
};

use cranelift_codegen::binemit::Reloc;

use cheby_codegen_clif::record::{
    CodeRecord, RecordContents, RecordError, RecordSymbol, SymbolKind, SymbolLinkage,
};

use crate::LinkError;
use crate::codeview::{self, CodeView, Constant, Memory};
use crate::dwarf::DebugInfo;
use crate::gc::{self, Split};

/// The most sections an object holds: the numbers above it are reserved
/// (`IMAGE_SYM_SECTION_MAX`).
const MAX_SECTIONS: usize = 0xfeff;

/// The object of a module's `record`, checked, whose file symbol is `name`,
/// with the debug info that `debug` asks for; `split` holds the entries that
/// left the module record, if it has one, and `record` is then
/// `split.record`.
///
/// # Errors
///
/// [`LinkError::Record`] if the record is malformed, [`LinkError::Object`]
/// if `object` refuses the object.
pub(crate) fn module(
    record: &CodeRecord,
    split: Option<&Split>,
    arch: Architecture,
    name: &str,
    debug: DebugInfo,
) -> Result<Vec<u8>, LinkError> {
    module_within(record, split, arch, name, debug, MAX_SECTIONS)
}

/// [`module`] for objects of at most `limit` sections.
pub(crate) fn module_within(
    record: &CodeRecord,
    split: Option<&Split>,
    arch: Architecture,
    name: &str,
    debug: DebugInfo,
    limit: usize,
) -> Result<Vec<u8>, LinkError> {
    let chunks = split.map_or(&[][..], |split| &split.chunks);
    // An entry and its sites have a section each, and a function, its unwind
    // data, the entry of that, its debug info and the constants of that. The
    // module's own debug info has two.
    let sections = chunks
        .len()
        .saturating_mul(2)
        .saturating_add(record.functions.len().saturating_mul(5))
        .saturating_add(record.data.len())
        .saturating_add(2);
    // A record without a module record is a few functions, all reached.
    let apart = split.is_some() && sections <= limit;
    let mut writer = Writer::new(record, arch, name, apart);
    writer.define()?;
    if let Some(split) = split {
        writer.entries(split)?;
    }
    writer.unwind()?;
    if let Some(debug) = codeview::module(record, name, debug, arch)? {
        writer.debug(&debug)?;
    }
    writer.finish()
}

/// The program object of `record`, checked, whose file symbol is `name`: it
/// also holds the marks before and after every module's entries, in place
/// of the record's imports of [`gc::bounds`].
///
/// # Errors
///
/// As [`module`].
pub(crate) fn program(
    record: &CodeRecord,
    arch: Architecture,
    name: &str,
) -> Result<Vec<u8>, LinkError> {
    let mut writer = Writer::new(record, arch, name, false);
    writer.marks();
    writer.define()?;
    writer.unwind()?;
    writer.finish()
}

/// An object in the making.
struct Writer<'a> {
    object: Object<'static>,
    record: &'a CodeRecord,
    /// Whether each definition gets a section of its own.
    apart: bool,
    /// The symbol of each of the record's symbols, by its index, once the
    /// object has it.
    symbols: Vec<Option<SymbolId>>,
    /// Where each of the record's functions lies.
    functions: Vec<Place>,
    /// Where each of its data objects lies.
    data: Vec<Place>,
    /// The one section of entries of an object that is not `apart`.
    entries: Option<SectionId>,
    /// Its one section of each other name that [`Writer::beside`] gave.
    shared: Vec<(&'static str, SectionId)>,
}

/// Where a definition lies.
#[derive(Clone, Copy)]
struct Place {
    section: SectionId,
    offset: u64,
    /// The group of the section, if it is a COMDAT.
    comdat: Option<ComdatId>,
}

impl Place {
    /// `offset` in the definition as an offset in its section.
    fn at(self, offset: u32) -> Result<u64, LinkError> {
        self.offset
            .checked_add(u64::from(offset))
            .ok_or_else(|| malformed("an offset"))
    }
}

const fn malformed(what: &'static str) -> LinkError {
    LinkError::Record(RecordError::Malformed(what))
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "passed to `map_err`, which hands over the error"
)]
fn refused(error: object::write::Error) -> LinkError {
    LinkError::Object(error.to_string())
}

/// What a definition holds, which picks its section.
#[derive(Clone, Copy)]
enum Holds {
    Code,
    Data,
    Constants,
    Zeros,
}

impl Holds {
    /// The one section of an object that is not `apart`.
    const fn shared(self) -> StandardSection {
        match self {
            Self::Code => StandardSection::Text,
            Self::Data => StandardSection::Data,
            Self::Constants => StandardSection::ReadOnlyData,
            Self::Zeros => StandardSection::UninitializedData,
        }
    }

    /// The name and the kind of a section of a definition's own.
    const fn own(self) -> (&'static [u8], SectionKind) {
        match self {
            Self::Code => (b".text", SectionKind::Text),
            Self::Data => (b".data", SectionKind::Data),
            Self::Constants => (b".rdata", SectionKind::ReadOnlyData),
            Self::Zeros => (b".bss", SectionKind::UninitializedData),
        }
    }
}

impl<'a> Writer<'a> {
    fn new(record: &'a CodeRecord, arch: Architecture, name: &str, apart: bool) -> Self {
        let mut object = Object::new(BinaryFormat::Coff, arch, Endianness::Little);
        object.add_file_symbol(name.as_bytes().to_vec());
        Self {
            object,
            record,
            apart,
            symbols: vec![None; record.symbols.len()],
            functions: Vec::with_capacity(record.functions.len()),
            data: Vec::with_capacity(record.data.len()),
            entries: None,
            shared: Vec::new(),
        }
    }

    /// Defines every function and data object of the record, in its order.
    fn define(&mut self) -> Result<(), LinkError> {
        for function in &self.record.functions {
            let place = self.place(
                function.symbol,
                Holds::Code,
                &RecordContents::Bytes(function.bytes.clone()),
                function.align,
            )?;
            self.functions.push(place);
        }
        for data in &self.record.data {
            let writable = matches!(
                self.record_symbol(data.symbol)?.kind,
                SymbolKind::Data { writable: true }
            );
            let holds = match (&data.contents, writable) {
                // `CodeRecord::check`: zeros have no relocations.
                (RecordContents::Zeros(_), _) => Holds::Zeros,
                (RecordContents::Bytes(_), true) => Holds::Data,
                (RecordContents::Bytes(_), false) => Holds::Constants,
            };
            let place = self.place(data.symbol, holds, &data.contents, data.align.unwrap_or(1))?;
            self.data.push(place);
        }
        Ok(())
    }

    fn record_symbol(&self, index: u32) -> Result<&'a RecordSymbol, LinkError> {
        self.record
            .symbol_at(index)
            .ok_or_else(|| malformed("a symbol index out of range"))
    }

    /// Defines the record's symbol `index` as `contents`, which `holds` puts
    /// into a section.
    fn place(
        &mut self,
        index: u32,
        holds: Holds,
        contents: &RecordContents,
        align: u64,
    ) -> Result<Place, LinkError> {
        let symbol = self.record_symbol(index)?;
        let id = if self.apart {
            let (name, kind) = holds.own();
            let id = self.object.add_section(Vec::new(), name.to_vec(), kind);
            // Before the leader's own symbol (module documentation).
            self.object.section_symbol(id);
            id
        } else {
            self.object.section_id(holds.shared())
        };
        let (offset, size) = match contents {
            // A definition of its own address needs a byte.
            RecordContents::Bytes(bytes) if bytes.is_empty() => {
                (self.object.append_section_data(id, &[0], align), 1)
            }
            RecordContents::Bytes(bytes) => (
                self.object.append_section_data(id, bytes, align),
                contents.size(),
            ),
            RecordContents::Zeros(size) => {
                let size = (*size).max(1);
                (self.object.append_section_bss(id, size, align), size)
            }
        };
        let leader = self.object.add_symbol(Symbol {
            name: symbol.name.as_bytes().to_vec(),
            value: offset,
            size,
            kind: match symbol.kind {
                SymbolKind::Function => ObjSymbolKind::Text,
                SymbolKind::Data { .. } => ObjSymbolKind::Data,
            },
            scope: match symbol.linkage {
                SymbolLinkage::Local => SymbolScope::Compilation,
                // COFF has no visibility: an executable exports what a
                // directive names, and no object has one.
                SymbolLinkage::Hidden | SymbolLinkage::Import | SymbolLinkage::Export => {
                    SymbolScope::Linkage
                }
            },
            weak: false,
            section: SymbolSection::Section(id),
            flags: SymbolFlags::None,
        });
        let comdat = self.apart.then(|| {
            self.object.add_comdat(Comdat {
                kind: ComdatKind::NoDuplicates,
                symbol: leader,
                sections: vec![id],
            })
        });
        let slot = usize::try_from(index)
            .ok()
            .and_then(|index| self.symbols.get_mut(index))
            .ok_or_else(|| malformed("a symbol index out of range"))?;
        *slot = Some(leader);
        Ok(Place {
            section: id,
            offset,
            comdat,
        })
    }

    /// The marks around the entries of every module: an entry of zeros,
    /// whose tag is no record's, and 8 bytes after the last one.
    fn marks(&mut self) {
        for (index, symbol) in self.record.symbols.iter().enumerate() {
            let (name, size) = match symbol.name.as_str() {
                gc::COFF_START => (gc::COFF_SECTION_START, gc::ENTRY),
                gc::COFF_END => (gc::COFF_SECTION_END, 8),
                _ => continue,
            };
            let section = self.object.add_section(
                Vec::new(),
                name.as_bytes().to_vec(),
                SectionKind::ReadOnlyData,
            );
            let id = self.object.add_symbol(Symbol {
                name: symbol.name.as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: ObjSymbolKind::Data,
                scope: SymbolScope::Compilation,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            });
            self.object.add_symbol_data(id, section, &vec![0; size], 8);
            if let Some(slot) = self.symbols.get_mut(index) {
                *slot = Some(id);
            }
        }
    }

    /// Adds the entries of `split`, whose record this is, each with its
    /// call sites.
    fn entries(&mut self, split: &Split) -> Result<(), LinkError> {
        let mut functions = std::collections::BTreeMap::new();
        for (function, &place) in self.record.functions.iter().zip(&self.functions) {
            let name = self.record_symbol(function.symbol)?.name.as_str();
            functions.insert(name, (function.symbol, place));
        }
        for chunk in &split.chunks {
            let &(symbol, place) = functions
                .get(chunk.function.as_str())
                .ok_or_else(|| malformed("an entry's function is not in the object"))?;
            let function = self.target(symbol)?;
            let entries = if let Some(comdat) = place.comdat {
                self.part(gc::COFF_SECTION, SectionKind::ReadOnlyData, comdat)
            } else if let Some(section) = self.entries {
                section
            } else {
                let name = gc::COFF_SECTION.as_bytes().to_vec();
                let section = self
                    .object
                    .add_section(Vec::new(), name, SectionKind::ReadOnlyData);
                self.entries = Some(section);
                section
            };
            let at = self
                .object
                .append_section_data(entries, &chunk.tagged(split.tag)?, 8);
            self.word(entries, at, function, 0)?;
            if chunk.sites.is_empty() {
                continue;
            }
            let sites = match place.comdat {
                Some(comdat) => self.part(".rdata", SectionKind::ReadOnlyData, comdat),
                None => self.object.section_id(StandardSection::ReadOnlyData),
            };
            let sites_at = self.object.append_section_data(sites, &chunk.sites, 8);
            let sites_symbol = self.object.section_symbol(sites);
            let ptr = at
                .checked_add(gc::SITES_PTR)
                .ok_or_else(|| malformed("an entry"))?;
            let addend = i64::try_from(sites_at).map_err(|_| malformed("call sites"))?;
            self.word(entries, ptr, sites_symbol, addend)?;
        }
        Ok(())
    }

    /// Adds the unwind data of the record's functions, each with its entry
    /// in the table that Windows reads (D-3210): the function's place, on
    /// x86-64 its end, and its data's place.
    fn unwind(&mut self) -> Result<(), LinkError> {
        let record = self.record;
        let ends = self.object.architecture() == Architecture::X86_64;
        for (at, unwind) in record.function_unwind()?.into_iter().enumerate() {
            if unwind.is_empty() {
                continue;
            }
            let (Some(function), Some(&place)) = (record.functions.get(at), self.functions.get(at))
            else {
                return Err(malformed("a function"));
            };
            let symbol = self.target(function.symbol)?;
            let data = self.beside(".xdata", SectionKind::ReadOnlyData, place);
            let data_at = self.object.append_section_data(data, unwind, 4);
            let data_symbol = self.object.section_symbol(data);
            let signed = |n: u64| i64::try_from(n).map_err(|_| malformed("unwind data"));
            let len = u64::try_from(function.bytes.len()).unwrap_or(u64::MAX);
            let mut words = vec![(symbol, 0)];
            if ends {
                words.push((symbol, signed(len)?));
            }
            words.push((data_symbol, signed(data_at)?));
            let table = self.beside(".pdata", SectionKind::ReadOnlyData, place);
            for (symbol, addend) in words {
                let offset = self.object.append_section_data(table, &[0; 4], 4);
                let flags = generic(RelocationKind::ImageOffset, RelocationEncoding::Generic, 32);
                self.relocate(table, offset, symbol, addend, flags)?;
            }
        }
        Ok(())
    }

    /// Adds the `CodeView` of the module: its own sections, and one for each
    /// function, whose places are the function's.
    fn debug(&mut self, debug: &CodeView) -> Result<(), LinkError> {
        let kind = SectionKind::Debug;
        for (name, bytes) in [(".debug$S", &debug.module), (".debug$T", &debug.types)] {
            let id = self
                .object
                .add_section(Vec::new(), name.as_bytes().to_vec(), kind);
            self.object.append_section_data(id, bytes, 4);
        }
        let record = self.record;
        for (at, symbols) in debug.functions.iter().enumerate() {
            let Some(symbols) = symbols else {
                continue;
            };
            let (Some(function), Some(&place)) = (record.functions.get(at), self.functions.get(at))
            else {
                return Err(malformed("a function"));
            };
            let symbol = self.target(function.symbol)?;
            // A section of its own even when the functions share theirs: each
            // starts with a signature.
            let id = match place.comdat {
                Some(comdat) => self.part(".debug$S", kind, comdat),
                None => self
                    .object
                    .add_section(Vec::new(), b".debug$S".to_vec(), kind),
            };
            self.object.append_section_data(id, &symbols.bytes, 4);
            for found in &symbols.places {
                self.name(id, found.at, symbol, i64::from(found.offset))?;
            }
            self.constants(id, place, &symbols.constants)?;
        }
        Ok(())
    }

    /// Makes `section`, a `.debug$S`, name `symbol` plus `addend` at `at`:
    /// four bytes for its place in its section and two for the section's
    /// number.
    fn name(
        &mut self,
        section: SectionId,
        at: u32,
        symbol: SymbolId,
        addend: i64,
    ) -> Result<(), LinkError> {
        let at = u64::from(at);
        let flags = generic(
            RelocationKind::SectionOffset,
            RelocationEncoding::Generic,
            32,
        );
        self.relocate(section, at, symbol, addend, flags)?;
        let flags = generic(
            RelocationKind::SectionIndex,
            RelocationEncoding::Generic,
            16,
        );
        self.relocate(section, at.saturating_add(4), symbol, 0, flags)
    }

    /// Makes `debug`, the `.debug$S` of the function at `place`, name the
    /// memory of its variables that are `constants`, and adds the memory that
    /// the program does not have.
    fn constants(
        &mut self,
        debug: SectionId,
        place: Place,
        constants: &[Constant],
    ) -> Result<(), LinkError> {
        let mut own = None;
        for &Constant { at, memory } in constants {
            let bits = match memory {
                Memory::Word(symbol) => {
                    let symbol = self.target(symbol)?;
                    self.name(debug, at, symbol, 0)?;
                    continue;
                }
                Memory::AddressOf(_) => 0,
                Memory::Value(bits) => bits,
            };
            let section = *own.get_or_insert_with(|| match place.comdat {
                Some(comdat) => self.part(".rdata", SectionKind::ReadOnlyData, comdat),
                None => self.object.section_id(StandardSection::ReadOnlyData),
            });
            let cell = self
                .object
                .append_section_data(section, &bits.to_le_bytes(), 8);
            if let Memory::AddressOf(symbol) = memory {
                let symbol = self.target(symbol)?;
                self.word(section, cell, symbol, 0)?;
            }
            let symbol = self.object.section_symbol(section);
            let cell = i64::try_from(cell).map_err(|_| malformed("a constant"))?;
            self.name(debug, at, symbol, cell)?;
        }
        Ok(())
    }

    /// The section `name` for what goes with the definition at `place`: one
    /// that the linker keeps with the definition, or the object's one section
    /// of the name when the definitions share theirs.
    fn beside(&mut self, name: &'static str, kind: SectionKind, place: Place) -> SectionId {
        if let Some(comdat) = place.comdat {
            return self.part(name, kind, comdat);
        }
        if let Some(&(_, id)) = self.shared.iter().find(|(known, _)| *known == name) {
            return id;
        }
        let id = self
            .object
            .add_section(Vec::new(), name.as_bytes().to_vec(), kind);
        self.shared.push((name, id));
        id
    }

    /// A section `name` that the linker keeps with the group `comdat`.
    fn part(&mut self, name: &str, kind: SectionKind, comdat: ComdatId) -> SectionId {
        let name = name.as_bytes().to_vec();
        let id = self.object.add_section(Vec::new(), name, kind);
        self.object.section_symbol(id);
        self.object.comdat_mut(comdat).sections.push(id);
        id
    }

    /// The object's symbol for the record's symbol `index`: its definition,
    /// or an import, which the first relocation to it adds.
    fn target(&mut self, index: u32) -> Result<SymbolId, LinkError> {
        let symbol = self.record_symbol(index)?;
        let slot = usize::try_from(index)
            .ok()
            .and_then(|index| self.symbols.get_mut(index))
            .ok_or_else(|| malformed("a symbol index out of range"))?;
        if let Some(id) = *slot {
            return Ok(id);
        }
        let id = self.object.add_symbol(Symbol {
            name: symbol.name.as_bytes().to_vec(),
            value: 0,
            size: 0,
            kind: match symbol.kind {
                SymbolKind::Function => ObjSymbolKind::Text,
                SymbolKind::Data { .. } => ObjSymbolKind::Data,
            },
            scope: SymbolScope::Unknown,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        *slot = Some(id);
        Ok(id)
    }

    /// The absolute word at `offset` of `section`: `symbol` plus `addend`.
    fn word(
        &mut self,
        section: SectionId,
        offset: u64,
        symbol: SymbolId,
        addend: i64,
    ) -> Result<(), LinkError> {
        let flags = generic(RelocationKind::Absolute, RelocationEncoding::Generic, 64);
        self.relocate(section, offset, symbol, addend, flags)
    }

    fn relocate(
        &mut self,
        section: SectionId,
        offset: u64,
        symbol: SymbolId,
        addend: i64,
        flags: RelocationFlags,
    ) -> Result<(), LinkError> {
        self.object
            .add_relocation(
                section,
                Relocation {
                    offset,
                    symbol,
                    addend,
                    flags,
                },
            )
            .map_err(refused)
    }

    /// Adds the record's relocations and writes the object.
    fn finish(mut self) -> Result<Vec<u8>, LinkError> {
        let record = self.record;
        for (at, function) in record.functions.iter().enumerate() {
            let place = *self
                .functions
                .get(at)
                .ok_or_else(|| malformed("a function"))?;
            for reloc in &function.relocs {
                let symbol = self.target(reloc.symbol)?;
                self.object
                    .add_relocation(
                        place.section,
                        Relocation {
                            offset: place.at(reloc.offset)?,
                            symbol,
                            addend: reloc.addend,
                            flags: text_flags(reloc.kind)?,
                        },
                    )
                    .map_err(refused)?;
            }
        }
        for (at, data) in record.data.iter().enumerate() {
            let place = *self
                .data
                .get(at)
                .ok_or_else(|| malformed("a data object"))?;
            for reloc in &data.relocs {
                let symbol = self.target(reloc.symbol)?;
                self.word(place.section, place.at(reloc.offset)?, symbol, reloc.addend)?;
            }
        }
        self.object.write().map_err(refused)
    }
}

const fn generic(kind: RelocationKind, encoding: RelocationEncoding, size: u8) -> RelocationFlags {
    RelocationFlags::Generic {
        kind,
        encoding,
        size,
    }
}

/// COFF's form of a relocation in text (D-913).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a record's text has no other kind, which `object::check_record` checks"
)]
fn text_flags(kind: Reloc) -> Result<RelocationFlags, LinkError> {
    Ok(match kind {
        Reloc::X86PCRel4 => generic(RelocationKind::Relative, RelocationEncoding::Generic, 32),
        Reloc::X86CallPCRel4 => {
            generic(RelocationKind::Relative, RelocationEncoding::X86Branch, 32)
        }
        Reloc::Arm64Call => generic(
            RelocationKind::Relative,
            RelocationEncoding::AArch64Call,
            26,
        ),
        Reloc::Aarch64AdrPrelPgHi21 => RelocationFlags::Coff {
            typ: pe::IMAGE_REL_ARM64_PAGEBASE_REL21,
        },
        Reloc::Aarch64AddAbsLo12Nc => RelocationFlags::Coff {
            typ: pe::IMAGE_REL_ARM64_PAGEOFFSET_12A,
        },
        _ => return Err(malformed("a text relocation that COFF does not have")),
    })
}
