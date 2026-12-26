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
//! Stream 1 names some streams, stream 3 lists the modules ([`super::dbi`]), and
//! each module has a stream of symbol records.

use std::ops::Range;

use super::dbi;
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

/// Reads `bytes` from the front. Each method is `None` past the end.
pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl<'a> Reader<'a> {
    pub(super) fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }

    pub(super) fn u16(&mut self) -> Option<u16> {
        self.take(2)?.first_chunk().copied().map(u16::from_le_bytes)
    }

    pub(super) fn u32(&mut self) -> Option<u32> {
        self.take(4)?.first_chunk().copied().map(u32::from_le_bytes)
    }

    pub(super) fn size(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    /// Skips to a multiple of 4 bytes from the start of a list of `len` bytes.
    pub(super) fn align(&mut self, len: usize) -> Option<()> {
        let at = len.checked_sub(self.0.len())?;
        self.take(at.checked_next_multiple_of(4)?.checked_sub(at)?)?;
        Some(())
    }

    /// The text up to the next zero, which is skipped.
    pub(super) fn text(&mut self) -> Option<String> {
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
    let list = streams.get(3).map_or(&[][..], Vec::as_slice);
    let modules = dbi::modules(list).ok_or("its list of modules is cut off")?;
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
        seen.extend(module.stream());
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
            3 => {
                let of = dbi::of(stream, &modules);
                parts.extend(of.ok_or("a part of its list of modules is cut off")?);
                continue;
            }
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
pub(super) fn part(name: &str, bytes: &[u8]) -> Part {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    Part::new(format!("the PDB's {name}"), bytes)
}

/// A stream: how long it is, and where its blocks lie in the file.
struct Stream {
    size: usize,
    block: usize,
    places: Vec<usize>,
}

impl Stream {
    fn read(file: &[u8], block: usize, blocks: &mut Reader<'_>, size: usize) -> Option<Self> {
        let mut places = Vec::new();
        for _ in 0..size.div_ceil(block.max(1)) {
            let at = blocks.size()?.checked_mul(block)?;
            file.get(at..at.checked_add(block)?)?;
            places.push(at);
        }
        Some(Self {
            size,
            block,
            places,
        })
    }

    fn bytes(&self, file: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for at in &self.places {
            out.extend_from_slice(file.get(*at..at.checked_add(self.block)?)?);
        }
        out.truncate(self.size);
        Some(out)
    }

    /// Where the word at `offset` lies in the file. No block ends in a word at
    /// a multiple of 4.
    fn word(&self, offset: usize) -> Option<Range<usize>> {
        if !offset.is_multiple_of(4) || offset.checked_add(4)? > self.size {
            return None;
        }
        let block = self.places.get(offset.checked_div(self.block)?)?;
        let at = block.checked_add(offset.checked_rem(self.block)?)?;
        Some(at..at.checked_add(4)?)
    }
}

/// Where each stream lies.
fn layout(bytes: &[u8]) -> Option<Vec<Stream>> {
    let mut header = Reader(bytes.strip_prefix(MAGIC)?);
    let block = header.size()?;
    let (_free, _blocks) = (header.u32()?, header.u32()?);
    let size = header.size()?;
    let _unknown = header.u32()?;
    let map = header.size()?;
    let mut map = Reader(bytes.get(map.checked_mul(block)?..)?);
    let directory = Stream::read(bytes, block, &mut map, size)?.bytes(bytes)?;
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
        .map(|size| Stream::read(bytes, block, &mut directory, size))
        .collect()
}

/// The bytes of each stream.
fn streams(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let layout = layout(bytes)?;
    layout.iter().map(|stream| stream.bytes(bytes)).collect()
}

/// Where the checksums of the sections without data lie in the PDB `bytes`
/// (D-3272): a section that is empty, or whose data is zeroed when the program
/// starts, has no bytes in its object.
///
/// # Errors
///
/// A file that is no PDB.
pub fn checksums_of_no_data(bytes: &[u8]) -> Result<Vec<Range<usize>>, String> {
    let found = || -> Option<Vec<Range<usize>>> {
        let layout = layout(bytes)?;
        let list = layout.get(3)?;
        let offsets = dbi::checksums_of_no_data(&list.bytes(bytes)?)?;
        offsets.into_iter().map(|at| list.word(at)).collect()
    };
    found().ok_or_else(|| "its list of modules is cut off".to_owned())
}

/// A PDB without what the build of `lld` decides ([`neutral()`]).
#[derive(Debug)]
pub struct Neutral {
    /// The PDB with the checksums and its hash set to 0.
    pub bytes: Vec<u8>,
    /// How many of the checksums were `0xffffffff`.
    pub ones: usize,
    /// The hash of the PDB, the first half of its id. `lld` writes a constant
    /// into the second half.
    pub hash: [u8; 8],
}

/// The PDB `bytes` with each checksum of no data that is `0xffffffff` set to
/// 0, the other value that `lld` writes there, and with the hash of the PDB
/// set to 0 in both of its places (D-3272). Every other byte is as it was, a
/// checksum of no data with a third value too.
///
/// # Errors
///
/// A file that is no PDB, or one whose id is not `lld`'s hash.
pub fn neutral(bytes: &[u8]) -> Result<Neutral, String> {
    let mut out = bytes.to_vec();
    let mut ones = 0_usize;
    for range in checksums_of_no_data(bytes)? {
        let word = out.get_mut(range).ok_or("a checksum is cut off")?;
        if *word == [0xff; 4] {
            word.fill(0);
            ones = ones.saturating_add(1);
        }
    }
    // The header has the version, the hash's first word, a count, and the id.
    let words = |at: [usize; 5]| {
        let layout = layout(bytes)?;
        let header = layout.get(1)?;
        let places = at.map(|at| header.word(at));
        let [Some(short), Some(low), Some(high), Some(rest), Some(end)] = places else {
            return None;
        };
        Some([short, low, high, rest, end])
    };
    let places = words([4, 12, 16, 20, 24]).ok_or("its header is cut off")?;
    let read = |range: &Range<usize>| bytes.get(range.clone()).unwrap_or_default();
    let [short, low, high, rest, end] = &places;
    if read(short) != read(low) || [read(rest), read(end)].concat() != b"LLD PDB." {
        return Err("its id is not the hash that lld writes".to_owned());
    }
    let hash = [read(low), read(high)].concat();
    let hash = *hash.first_chunk().ok_or("its header is cut off")?;
    for range in [short, low, high] {
        if let Some(word) = out.get_mut(range.clone()) {
            word.fill(0);
        }
    }
    Ok(Neutral {
        bytes: out,
        ones,
        hash,
    })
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

/// The names in `stream`, which has the form of `/names`.
pub(super) fn files(stream: &[u8]) -> Option<Vec<String>> {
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
