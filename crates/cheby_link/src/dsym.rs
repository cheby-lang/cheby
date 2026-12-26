//! The `.dSYM` of a macOS executable (D-2482, D-2920 to D-2925), which
//! [`crate::link::link`] writes beside every executable it links for macOS.
//!
//! A Mach-O linker leaves DWARF in the objects, and D-2792's line drops
//! even the references to them, so a macOS executable holds no debug info.
//! `cheby` writes it itself, as Apple's `dsymutil` would, but from the code
//! records of the link and not from the objects:
//!
//! ```text
//! <exe>.dSYM/Contents/Info.plist
//! <exe>.dSYM/Contents/Resources/DWARF/<exe>
//! <exe>.dSYM/Contents/Resources/Python/<exe>.py
//! ```
//!
//! - The addresses come from the linker's map file ([`crate::link_map`],
//!   D-2922), which says for each object where each of its functions is. A
//!   function that `-dead_strip` dropped is not there and gets no DWARF.
//! - The DWARF is one compile unit per module ([`crate::dwarf::linked`],
//!   D-2923), with what the module's object would have: line tables, or
//!   full debug info for `--debug-info`. The runtime archive's code gets
//!   none, only its names in the symbol table (D-2924).
//! - The file is a Mach-O file of type `MH_DSYM` ([`companion`], D-2925)
//!   with the executable's `LC_UUID`, by which a debugger knows the two
//!   belong together, its `LC_BUILD_VERSION`, its symbols and its segments
//!   and sections at their addresses but without contents, then the segment
//!   `__DWARF`. The layout is `dsymutil`'s.
//! - With full debug info the Python file holds the formatters that `lldb`
//!   loads with the `.dSYM` ([`crate::debuggers`], D-3220).
//! - The directory is made in the link's staging directory and moved into
//!   place with the executable ([`install`], D-2921), so nothing that is half
//!   written is ever at the final path.
//!
//! Nothing here depends on the host or on where the build ran, so the
//! `.dSYM` is the same bytes wherever the executable is (D-934, D-2491).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use cheby_codegen_clif::record::{CodeRecord, SymbolKind, SymbolLinkage};
use object::Endianness;
use object::endian::{U32, U64};
use object::macho::{
    self, MachHeader64, Nlist64, Section64, SectionFlags, SegmentCommand64, SegmentFlags,
    SymtabCommand,
};
use object::pod::bytes_of;
use object::read::macho::{MachHeader as _, Nlist as _, Segment as _};

use crate::LinkError;
use crate::debuggers;
use crate::dwarf::{self, DebugInfo, LinkedRecord};
use crate::link_map::{self, Placements};

/// The map file's name in the objects' directory, where the linker writes
/// it. No object's file has it, since theirs end with `.o`.
pub(crate) const MAP_FILE: &str = "cb$map";

/// What the `.dSYM` of a link is written from.
#[derive(Clone, Copy, Debug)]
pub struct DebugRecords<'a> {
    /// `(module path, record)` of the module objects of the link, each
    /// replayed from its record under that path.
    pub records: &'a [(&'a str, &'a CodeRecord)],
    /// How much debug info the `.dSYM` gets.
    pub level: DebugInfo,
}

/// What the file offsets of the symbols and of `__DWARF`, and its address,
/// are multiples of, as `dsymutil` has them.
const PAGE: u64 = 0x1000;

/// `<name>.dSYM`, the directory's name for the executable `name`.
#[must_use]
pub fn bundle_name(name: &OsStr) -> OsString {
    let mut bundle = name.to_owned();
    bundle.push(".dSYM");
    bundle
}

/// Writes the `.dSYM` of `staged`, the linked executable, beside it, and
/// gives its path. `map` is the linker's map file and `debug` the records
/// of the link's modules, whose objects are the files `object_file` names.
///
/// # Errors
///
/// [`LinkError::Object`] when the map or the executable is not what a
/// macOS link writes, and [`LinkError::Io`] when a file cannot be read or
/// written.
pub(crate) fn write(
    staged: &Path,
    map: &Path,
    debug: DebugRecords<'_>,
    object_file: impl Fn(&str) -> String,
) -> Result<PathBuf, LinkError> {
    let io = |what: &str, path: &Path, e: std::io::Error| {
        LinkError::Io(format!("cannot {what} `{}`: {e}", path.display()))
    };
    let name = staged.file_name().unwrap_or_default();
    let exe = std::fs::read(staged).map_err(|e| io("read", staged, e))?;
    let text = std::fs::read(map).map_err(|e| io("read", map, e))?;
    let text = String::from_utf8_lossy(&text);
    let image = Image::read(&exe)?;
    let placements = link_map::placements(&text)?;
    let mut records = locate(debug.records, &placements, &object_file)?;
    if debug.level == DebugInfo::Full {
        locate_data(&mut records, debug.records, &placements, &object_file)?;
    }
    for address in records.iter().flat_map(|r| &r.addresses).flatten() {
        if !image.is_code(*address) {
            return Err(dsym_error("a function outside of the executable's code"));
        }
    }
    let sections = dwarf::linked(&records, debug.level, image.architecture())?;
    let bytes = image.companion(&sections)?;

    let bundle = staged.with_file_name(bundle_name(name));
    let contents = bundle.join("Contents");
    let dir = contents.join("Resources").join("DWARF");
    std::fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
    let plist = contents.join("Info.plist");
    std::fs::write(&plist, info_plist(&name.to_string_lossy()))
        .map_err(|e| io("write", &plist, e))?;
    let file = dir.join(name);
    std::fs::write(&file, bytes).map_err(|e| io("write", &file, e))?;
    if debug.level == DebugInfo::Full {
        let dir = contents.join("Resources").join("Python");
        std::fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        let file = dir.join(format!("{}.py", debuggers::lldb_module(name)));
        std::fs::write(&file, debuggers::PYTHON).map_err(|e| io("write", &file, e))?;
    }
    Ok(bundle)
}

/// Moves the executable `staged` to `output` and its `.dSYM`, `bundle`,
/// beside it under its own name (D-2921), or its PDB as such (D-3211). Whatever is at the `.dSYM`'s path goes first, into
/// the staging directory, which the link deletes, so an executable never
/// stands beside the `.dSYM` of an earlier build. When the executable
/// cannot be moved, the earlier `.dSYM` is put back.
///
/// # Errors
///
/// [`LinkError::Io`] when something cannot be moved.
pub(crate) fn install(staged: &Path, bundle: &Path, output: &Path) -> Result<(), LinkError> {
    let io = |path: &Path, e: std::io::Error| {
        LinkError::Io(format!("cannot write `{}`: {e}", path.display()))
    };
    let place = output.with_file_name(bundle.file_name().unwrap_or_default());
    let mut old = bundle.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    let replaced = match std::fs::rename(&place, &old) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(io(&place, e)),
    };
    if let Err(e) = std::fs::rename(staged, output) {
        if replaced {
            // The first error is the one to report.
            let _ = std::fs::rename(&old, &place);
        }
        return Err(io(output, e));
    }
    std::fs::rename(bundle, &place).map_err(|e| io(&place, e))
}

/// Each of `records` with the addresses that `placements` gives its
/// functions. A function has none when the map does not list it, since the
/// linker dropped it, and when its entry is smaller than its code or at the
/// address of another one, since the linker folded it into that one.
fn locate<'a>(
    records: &'a [(&'a str, &'a CodeRecord)],
    placements: &Placements<'_>,
    object_file: impl Fn(&str) -> String,
) -> Result<Vec<LinkedRecord<'a>>, LinkError> {
    let mut taken = BTreeSet::new();
    let mut out = Vec::with_capacity(records.len());
    for &(module, record) in records {
        let file = object_file(module);
        let addresses = record
            .functions
            .iter()
            .map(|function| {
                // Mach-O names have an underscore before them.
                let name = format!("_{}", record.symbol_at(function.symbol)?.name);
                let entry = placements.get(&(file.as_str(), name.as_str()))?;
                let len = u64::try_from(function.bytes.len()).ok()?;
                (entry.size >= len && taken.insert(entry.address)).then_some(entry.address)
            })
            .collect();
        out.push(LinkedRecord {
            record,
            addresses,
            data: BTreeMap::new(),
            pointer: None,
        });
    }
    let functions = records.iter().any(|(_, r)| !r.functions.is_empty());
    if functions && taken.is_empty() {
        return Err(dsym_error(
            "the linker's map file has no function of the program",
        ));
    }
    Ok(out)
}

/// Gives each of `out`, which [`locate`] made from `records`, the addresses
/// of its data objects, which a variable that is a constant names (D-3227):
/// one that the record defines from its own object, and another from the
/// object that has it, since such a name is one in the program. With them
/// goes the word that such a variable's place reads (D-3261).
///
/// # Errors
///
/// [`LinkError::Record`] when a module record is malformed.
fn locate_data(
    out: &mut [LinkedRecord<'_>],
    records: &[(&str, &CodeRecord)],
    placements: &Placements<'_>,
    object_file: impl Fn(&str) -> String,
) -> Result<(), LinkError> {
    let mut shared: BTreeMap<&str, u64> = BTreeMap::new();
    for (&(_, name), entry) in placements {
        shared.entry(name).or_insert(entry.address);
    }
    for (out, &(module, record)) in out.iter_mut().zip(records) {
        let file = object_file(module);
        for (index, symbol) in (0..).zip(&record.symbols) {
            if !matches!(symbol.kind, SymbolKind::Data { .. }) {
                continue;
            }
            let name = format!("_{}", symbol.name);
            let address = if symbol.linkage == SymbolLinkage::Import {
                shared.get(name.as_str()).copied()
            } else {
                let entry = placements.get(&(file.as_str(), name.as_str()));
                entry.map(|entry| entry.address)
            };
            if let Some(address) = address {
                out.data.insert(index, address);
            }
        }
        let split = crate::gc::split(record, module)?;
        out.pointer = dwarf::pointer(split.as_ref().map_or(record, |split| &split.record));
    }
    Ok(())
}

/// The `Info.plist` of the `.dSYM` of the executable `name`, as
/// `dsymutil` writes it for an executable without one of its own.
#[must_use]
pub fn info_plist(name: &str) -> String {
    let name = name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut text = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple Computer//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         \t<dict>\n",
    );
    for (key, value) in [
        ("CFBundleDevelopmentRegion", "English"),
        (
            "CFBundleIdentifier",
            &*format!("com.apple.xcode.dsym.{name}"),
        ),
        ("CFBundleInfoDictionaryVersion", "6.0"),
        ("CFBundlePackageType", "dSYM"),
        ("CFBundleSignature", "????"),
        ("CFBundleShortVersionString", "1.0"),
        ("CFBundleVersion", "1"),
    ] {
        for part in [
            "\t\t<key>",
            key,
            "</key>\n\t\t<string>",
            value,
            "</string>\n",
        ] {
            text.push_str(part);
        }
    }
    text.push_str("\t</dict>\n</plist>\n");
    text
}

/// The Mach-O file of the `.dSYM` of the executable `exe` with the DWARF
/// sections `dwarf`, each under its `.debug_*` name (D-2925).
///
/// # Errors
///
/// [`LinkError::Object`] when `exe` is not a 64-bit little-endian Mach-O
/// executable with an `LC_UUID`, or the file would pass 4 GiB.
pub fn companion(exe: &[u8], dwarf: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, LinkError> {
    Image::read(exe)?.companion(dwarf)
}

type Header = MachHeader64<Endianness>;

/// What the `.dSYM` takes from its executable.
struct Image<'a> {
    header: &'a Header,
    /// `LC_UUID` and, when there is one, `LC_BUILD_VERSION`, as they are.
    commands: Vec<&'a [u8]>,
    segments: Vec<(SegmentCommand64<Endianness>, &'a [Section64<Endianness>])>,
    /// Each symbol but the debugging ones, with its name.
    symbols: Vec<(Nlist64<Endianness>, &'a [u8])>,
}

const ENDIAN: Endianness = Endianness::Little;

impl<'a> Image<'a> {
    fn read(exe: &'a [u8]) -> Result<Self, LinkError> {
        let bad = |e: object::Error| dsym_error(&format!("the executable: {e}"));
        let header = Header::parse(exe, 0).map_err(bad)?;
        if !header.is_little_endian() || header.filetype(ENDIAN) != macho::MH_EXECUTE {
            return Err(dsym_error("the linker wrote no executable for macOS"));
        }
        let mut image = Self {
            header,
            commands: Vec::new(),
            segments: Vec::new(),
            symbols: Vec::new(),
        };
        let mut build_version = None;
        let mut commands = header.load_commands(ENDIAN, exe, 0).map_err(bad)?;
        while let Some(command) = commands.next().map_err(bad)? {
            if command.cmd() == macho::LC_UUID {
                image.commands.push(command.raw_data());
            } else if command.cmd() == macho::LC_BUILD_VERSION {
                build_version = Some(command.raw_data());
            } else if let Some((segment, data)) = command.segment_64().map_err(bad)? {
                let sections = segment.sections(ENDIAN, data).map_err(bad)?;
                image.segments.push((*segment, sections));
            } else if let Some(symtab) = command.symtab().map_err(bad)? {
                let table = symtab.symbols::<Header, _>(ENDIAN, exe).map_err(bad)?;
                for symbol in table.iter().filter(|symbol| !symbol.is_stab()) {
                    let name = symbol.name(ENDIAN, table.strings()).map_err(bad)?;
                    image.symbols.push((*symbol, name));
                }
            }
        }
        if image.commands.len() != 1 {
            return Err(dsym_error("the executable has no `LC_UUID`"));
        }
        image.commands.extend(build_version);
        Ok(image)
    }

    fn architecture(&self) -> object::Architecture {
        if self.header.cputype(ENDIAN) == macho::CPU_TYPE_X86_64 {
            object::Architecture::X86_64
        } else {
            object::Architecture::Aarch64
        }
    }

    /// Whether `address` is in `__TEXT,__text`.
    fn is_code(&self, address: u64) -> bool {
        self.segments
            .iter()
            .flat_map(|(_, sections)| *sections)
            .filter(|s| s.sectname == padded("__text") && s.segname == padded("__TEXT"))
            .any(|s| {
                address
                    .checked_sub(s.addr.get(ENDIAN))
                    .is_some_and(|offset| offset < s.size.get(ENDIAN))
            })
    }

    /// See [`companion`].
    fn companion(&self, dwarf: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, LinkError> {
        let segments = self
            .segments
            .len()
            .saturating_add(usize::from(!dwarf.is_empty()));
        let sections = self
            .segments
            .iter()
            .map(|(_, sections)| sections.len())
            .sum::<usize>()
            .saturating_add(dwarf.len());
        let commands_size = self
            .commands
            .iter()
            .map(|command| command.len())
            .sum::<usize>()
            .saturating_add(size_of::<SymtabCommand<Endianness>>())
            .saturating_add(segments.saturating_mul(size_of::<SegmentCommand64<Endianness>>()))
            .saturating_add(sections.saturating_mul(size_of::<Section64<Endianness>>()));

        // The symbols, whose names start after an empty one.
        let mut strings = vec![0];
        let mut symbols = Vec::new();
        for (symbol, name) in &self.symbols {
            let mut symbol = *symbol;
            symbol.n_strx = u32_of(strings.len())?;
            strings.extend_from_slice(name);
            strings.push(0);
            symbols.extend_from_slice(bytes_of(&symbol));
        }
        let symbols_at = aligned(size_of::<Header>().saturating_add(commands_size))?;
        let strings_at = symbols_at.saturating_add(symbols.len());
        let dwarf_at = aligned(strings_at.saturating_add(strings.len()))?;

        let mut out = Vec::new();
        let mut header = *self.header;
        header.filetype = U32::new(ENDIAN, macho::MH_DSYM);
        let count = self
            .commands
            .len()
            .saturating_add(1)
            .saturating_add(segments);
        header.ncmds = u32_of(count)?;
        header.sizeofcmds = u32_of(commands_size)?;
        header.flags = U32::new(ENDIAN, macho::FileFlags(0));
        out.extend_from_slice(bytes_of(&header));
        for command in &self.commands {
            out.extend_from_slice(command);
        }
        out.extend_from_slice(bytes_of(&SymtabCommand {
            cmd: U32::new(ENDIAN, macho::LC_SYMTAB),
            cmdsize: u32_of(size_of::<SymtabCommand<Endianness>>())?,
            symoff: u32_of(symbols_at)?,
            nsyms: u32_of(self.symbols.len())?,
            stroff: u32_of(strings_at)?,
            strsize: u32_of(strings.len())?,
        }));
        let mut end = 0_u64;
        for (segment, sections) in &self.segments {
            let mut segment = *segment;
            end = end.max(
                segment
                    .vmaddr
                    .get(ENDIAN)
                    .saturating_add(segment.vmsize.get(ENDIAN)),
            );
            let (at, size) = if segment.segname == padded("__LINKEDIT") {
                let size = symbols.len().saturating_add(strings.len());
                segment.vmsize = u64_of(aligned(size)?)?;
                (symbols_at, size)
            } else {
                (0, 0)
            };
            segment.fileoff = u64_of(at)?;
            segment.filesize = u64_of(size)?;
            out.extend_from_slice(bytes_of(&segment));
            for section in *sections {
                let mut section = *section;
                section.offset = U32::new(ENDIAN, 0);
                section.reloff = U32::new(ENDIAN, 0);
                section.nreloc = U32::new(ENDIAN, 0);
                out.extend_from_slice(bytes_of(&section));
            }
        }
        if !dwarf.is_empty() {
            let start = end.checked_next_multiple_of(PAGE).ok_or_else(too_large)?;
            dwarf_commands(&mut out, dwarf, start, dwarf_at)?;
        }
        out.resize(symbols_at, 0);
        out.extend_from_slice(&symbols);
        out.extend_from_slice(&strings);
        if !dwarf.is_empty() {
            out.resize(dwarf_at, 0);
            for (_, bytes) in dwarf {
                out.extend_from_slice(bytes);
            }
        }
        Ok(out)
    }
}

/// Writes the command of the segment `__DWARF`, at the address `address`
/// and the file offset `at`, whose sections are `dwarf`, one after another.
fn dwarf_commands(
    out: &mut Vec<u8>,
    dwarf: &[(&str, Vec<u8>)],
    address: u64,
    at: usize,
) -> Result<(), LinkError> {
    let size = dwarf
        .iter()
        .fold(0_usize, |size, (_, bytes)| size.saturating_add(bytes.len()));
    out.extend_from_slice(bytes_of(&SegmentCommand64 {
        cmd: U32::new(ENDIAN, macho::LC_SEGMENT_64),
        cmdsize: u32_of(
            size_of::<SegmentCommand64<Endianness>>().saturating_add(
                dwarf
                    .len()
                    .saturating_mul(size_of::<Section64<Endianness>>()),
            ),
        )?,
        segname: padded("__DWARF"),
        vmaddr: U64::new(ENDIAN, address),
        vmsize: u64_of(aligned(size)?)?,
        fileoff: u64_of(at)?,
        filesize: u64_of(size)?,
        maxprot: U32::new(
            ENDIAN,
            macho::VM_PROT_READ | macho::VM_PROT_WRITE | macho::VM_PROT_EXECUTE,
        ),
        initprot: U32::new(ENDIAN, macho::VM_PROT_READ | macho::VM_PROT_WRITE),
        nsects: u32_of(dwarf.len())?,
        flags: U32::new(ENDIAN, SegmentFlags(0)),
    }));
    let mut offset = 0_usize;
    for (name, bytes) in dwarf {
        out.extend_from_slice(bytes_of(&Section64 {
            sectname: padded(&name.replacen('.', "__", 1)),
            segname: padded("__DWARF"),
            addr: U64::new(
                ENDIAN,
                address.saturating_add(u64::try_from(offset).map_err(|_| too_large())?),
            ),
            size: u64_of(bytes.len())?,
            offset: u32_of(at.saturating_add(offset))?,
            align: U32::new(ENDIAN, 0),
            reloff: U32::new(ENDIAN, 0),
            nreloc: U32::new(ENDIAN, 0),
            flags: U32::new(ENDIAN, SectionFlags(0)),
            reserved1: U32::new(ENDIAN, 0),
            reserved2: U32::new(ENDIAN, 0),
            reserved3: U32::new(ENDIAN, 0),
        }));
        offset = offset.saturating_add(bytes.len());
    }
    Ok(())
}

/// `name` as the 16 bytes of a segment's or section's name, cut there.
fn padded(name: &str) -> [u8; 16] {
    let mut out = [0; 16];
    for (to, from) in out.iter_mut().zip(name.bytes()) {
        *to = from;
    }
    out
}

/// `size` rounded up to a multiple of [`PAGE`].
fn aligned(size: usize) -> Result<usize, LinkError> {
    usize::try_from(PAGE)
        .ok()
        .and_then(|page| size.checked_next_multiple_of(page))
        .ok_or_else(too_large)
}

fn u32_of(value: usize) -> Result<U32<Endianness>, LinkError> {
    let value = u32::try_from(value).map_err(|_| too_large())?;
    Ok(U32::new(ENDIAN, value))
}

fn u64_of(value: usize) -> Result<U64<Endianness>, LinkError> {
    let value = u64::try_from(value).map_err(|_| too_large())?;
    Ok(U64::new(ENDIAN, value))
}

fn too_large() -> LinkError {
    dsym_error("more than 4 GiB of debug info")
}

fn dsym_error(what: &str) -> LinkError {
    LinkError::Object(format!("the `.dSYM` (D-2482): {what}"))
}
