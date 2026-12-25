//! What a PDB consists of, for the comparison of executables (D-3270).
//!
//! An executable for Windows holds a hash of its PDB, so one byte there that
//! depends on the host shows in the executable, and says nothing about its
//! place. So the PDB is taken apart: what `lld-link` wrote about itself, each
//! module with its name and its object file, each file name, and each of the
//! other streams. The names are in the parts' names, so a list of parts shows
//! a name that differs as it is.
//!
//! A PDB is a file of blocks. A directory names the blocks of each stream.
//! Stream 1 names some streams, stream 3 lists the modules, and each module
//! has a stream of symbol records.

use super::parts::Part;

/// The name of the part that is the whole PDB.
pub const PDB: &str = "the PDB";
/// The name of the stream that holds the hash of the PDB.
pub const PDB_HEADER: &str = "the PDB's header";

const MAGIC: &[u8] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";
/// The name of the module that `lld-link` describes itself in.
const LINKER: &str = "* Linker *";
/// The record with the linker's directory, name and arguments.
const S_ENVBLOCK: u16 = 0x113d;
/// The stream that holds the file names.
const NAMES: &str = "/names";
/// A module without symbols has this stream.
const NO_STREAM: u16 = u16::MAX;

/// Reads `bytes` from the front. Each method is `None` past the end.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2)?.first_chunk().copied().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)?.first_chunk().copied().map(u32::from_le_bytes)
    }

    fn size(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    /// The text up to the next zero, which is skipped.
    fn text(&mut self) -> Option<String> {
        let len = self.0.iter().position(|byte| *byte == 0)?;
        let text = String::from_utf8_lossy(self.take(len)?).into_owned();
        self.take(1)?;
        Some(text)
    }
}

/// The parts of the PDB `bytes`, the whole file last.
///
/// # Errors
///
/// A file that is no PDB.
pub fn of(bytes: &[u8]) -> Result<Vec<Part>, String> {
    let streams = streams(bytes).ok_or("it is no PDB, or its directory is cut off")?;
    let mut parts = Vec::new();
    let modules = modules(&streams).ok_or("its list of modules is cut off")?;
    for module in &modules {
        if module.name == LINKER {
            let symbols = module.symbols(&streams).unwrap_or_default();
            let fields = environment(symbols).ok_or("its record of the linker is cut off")?;
            for pair in fields.chunks(2) {
                let [name, value] = pair else { continue };
                parts.push(part(&format!("`{name}`: {value}"), value.as_bytes()));
            }
        }
    }
    let mut seen = Vec::new();
    for module in &modules {
        seen.push(usize::from(module.stream));
        parts.push(part(
            &format!("module {} from {}", module.name, module.object),
            module.symbols(&streams).unwrap_or_default(),
        ));
    }
    let named = named(&streams).ok_or("its list of named streams is cut off")?;
    for (name, stream) in &named {
        if name == NAMES {
            let stream = streams.get(*stream).map_or(&[][..], Vec::as_slice);
            for file in files(stream).ok_or("its list of file names is cut off")? {
                parts.push(part(&format!("file name {file}"), file.as_bytes()));
            }
        }
    }
    for (index, stream) in streams.iter().enumerate() {
        if seen.contains(&index) {
            continue;
        }
        let name = match index {
            1 => PDB_HEADER.to_owned(),
            2 => "the PDB's types".to_owned(),
            3 => "the PDB's list of modules".to_owned(),
            4 => "the PDB's ids".to_owned(),
            _ => named
                .iter()
                .find(|(_, stream)| *stream == index)
                .map_or_else(
                    || format!("the PDB's stream {index}"),
                    |(name, _)| format!("the PDB's stream {name}"),
                ),
        };
        parts.push(Part::new(name, stream));
    }
    parts.push(Part::new(PDB, bytes));
    Ok(parts)
}

/// A part of the PDB. Its name is one line in a list of parts.
fn part(name: &str, bytes: &[u8]) -> Part {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    Part::new(format!("the PDB's {name}"), bytes)
}

/// The bytes of each stream.
fn streams(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut header = Reader(bytes.strip_prefix(MAGIC)?);
    let block = header.size()?;
    let (_free, _blocks) = (header.u32()?, header.u32()?);
    let directory = header.size()?;
    let _unknown = header.u32()?;
    let map = header.size()?;
    let gather = |blocks: &mut Reader<'_>, size: usize| {
        let mut out = Vec::new();
        for _ in 0..size.div_ceil(block.max(1)) {
            let at = blocks.size()?.checked_mul(block)?;
            out.extend_from_slice(bytes.get(at..at.checked_add(block)?)?);
        }
        out.truncate(size);
        Some(out)
    };
    let directory = gather(
        &mut Reader(bytes.get(map.checked_mul(block)?..)?),
        directory,
    )?;
    let mut directory = Reader(&directory);
    let sizes: Vec<usize> = (0..directory.u32()?)
        .map(|_| directory.u32())
        .map(|size| match size? {
            // A stream that was deleted.
            u32::MAX => Some(0),
            size => usize::try_from(size).ok(),
        })
        .collect::<Option<_>>()?;
    sizes
        .into_iter()
        .map(|size| gather(&mut directory, size))
        .collect()
}

/// A module of the list in stream 3.
struct Module {
    name: String,
    object: String,
    stream: u16,
}

impl Module {
    fn symbols<'a>(&self, streams: &'a [Vec<u8>]) -> Option<&'a [u8]> {
        if self.stream == NO_STREAM {
            return None;
        }
        streams.get(usize::from(self.stream)).map(Vec::as_slice)
    }
}

fn modules(streams: &[Vec<u8>]) -> Option<Vec<Module>> {
    let mut list = Reader(streams.get(3)?);
    // The header has 64 bytes, and at 24 the size of the list after it.
    list.take(24)?;
    let size = list.size()?;
    list.take(36)?;
    let mut list = Reader(list.take(size)?);
    let mut out = Vec::new();
    while !list.0.is_empty() {
        let left = list.0.len();
        // Its number, a contribution to a section, and flags.
        list.take(34)?;
        let stream = list.u16()?;
        list.take(28)?;
        out.push(Module {
            name: list.text()?,
            object: list.text()?,
            stream,
        });
        // An entry has a multiple of 4 bytes.
        let odd = left.saturating_sub(list.0.len()) % 4;
        list.take(if odd == 0 {
            0
        } else {
            4_usize.saturating_sub(odd)
        })?;
    }
    Some(out)
}

/// The names and values that `lld-link` wrote about itself in `symbols`.
fn environment(symbols: &[u8]) -> Option<Vec<String>> {
    let mut records = Reader(symbols);
    if symbols.is_empty() {
        return Some(Vec::new());
    }
    records.take(4)?;
    while !records.0.is_empty() {
        let len = usize::from(records.u16()?);
        let mut record = Reader(records.take(len)?);
        if record.u16()? != S_ENVBLOCK {
            continue;
        }
        record.take(1)?;
        let mut fields = Vec::new();
        // An empty text ends the fields.
        while let Some(text) = record.text().filter(|text| !text.is_empty()) {
            fields.push(text);
        }
        return Some(fields);
    }
    Some(Vec::new())
}

/// The streams that have a name.
fn named(streams: &[Vec<u8>]) -> Option<Vec<(String, usize)>> {
    let mut header = Reader(streams.get(1)?);
    // The version, a time, a count and the id.
    header.take(28)?;
    let size = header.size()?;
    let names = header.take(size)?;
    let entries = header.u32()?;
    let _capacity = header.u32()?;
    // Which places of the table are in use, and which were.
    for _ in 0..2 {
        let words = header.size()?;
        header.take(words.checked_mul(4)?)?;
    }
    let mut out: Vec<(String, usize)> = (0..entries)
        .map(|_| {
            let name = Reader(names.get(header.size()?..)?).text()?;
            Some((name, header.size()?))
        })
        .collect::<Option<_>>()?;
    out.sort();
    Some(out)
}

/// The file names in the stream `/names`.
fn files(stream: &[u8]) -> Option<Vec<String>> {
    let mut stream = Reader(stream);
    let (_signature, _version) = (stream.u32()?, stream.u32()?);
    let size = stream.size()?;
    let mut texts = Reader(stream.take(size)?);
    let mut out = Vec::new();
    while !texts.0.is_empty() {
        out.push(texts.text()?);
    }
    // The first text is empty.
    out.retain(|text| !text.is_empty());
    Some(out)
}
