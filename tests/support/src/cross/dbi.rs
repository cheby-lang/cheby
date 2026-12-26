//! The list of modules of a PDB, stream 3, taken apart (D-3271).
//!
//! After a header the stream has an entry for each module, the contributions
//! of every input section to the executable's sections, the map of those
//! sections, the source files of each module, the names of the edit-and-continue
//! part, and the numbers of further streams. A part of it has its numbers in
//! its name, so that a difference shows them as each host wrote them. Where
//! there are many, the name has their count, and the part the hash.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::parts::Part;
use super::pdb::{Reader, files, part};

/// A module without symbols has this stream.
const NO_STREAM: u16 = u16::MAX;
/// The size of a contribution.
const CONTRIBUTION: usize = 28;
/// Where the checksum of its data lies in a contribution.
const CHECKSUM: usize = 20;
/// The flag of a section that has no bytes in its object.
const UNINITIALIZED: u32 = 0x80;
/// The most contributions of a module, or values of a field, that a name has.
const SHOWN: usize = 2;

/// A module of the list.
pub(super) struct Module {
    pub(super) name: String,
    pub(super) object: String,
    stream: u16,
    /// Its entry up to the names, and the numbers in it.
    entry: Vec<u8>,
    numbers: String,
}

impl Module {
    /// The number of its stream, if it has one.
    pub(super) fn stream(&self) -> Option<usize> {
        (self.stream != NO_STREAM).then(|| usize::from(self.stream))
    }

    /// The bytes of its stream.
    pub(super) fn symbols<'a>(&self, streams: &'a [Vec<u8>]) -> Option<&'a [u8]> {
        streams.get(self.stream()?).map(Vec::as_slice)
    }
}

/// A contribution of an input section, each field with its name.
struct Contribution<'a> {
    bytes: &'a [u8],
    fields: [(&'static str, u32); 9],
}

impl<'a> Contribution<'a> {
    fn read(list: &mut Reader<'a>) -> Option<Self> {
        let bytes = list.take(CONTRIBUTION)?;
        let mut from = Reader(bytes);
        Some(Self {
            bytes,
            fields: [
                ("section", from.u16()?.into()),
                ("padding", from.u16()?.into()),
                ("offset", from.u32()?),
                ("size", from.u32()?),
                ("flags", from.u32()?),
                ("module", from.u16()?.into()),
                ("padding after the module", from.u16()?.into()),
                ("checksum of the data", from.u32()?),
                ("checksum of the relocations", from.u32()?),
            ],
        })
    }

    fn field(&self, name: &str) -> u32 {
        let found = self.fields.iter().find(|(field, _)| *field == name);
        found.map_or(0, |(_, value)| *value)
    }

    fn text(&self) -> String {
        numbers_of(&self.fields)
    }
}

/// The numbers in `fields` that are not 0, each after its name.
fn numbers_of(fields: &[(&str, u32)]) -> String {
    let shown: Vec<String> = fields
        .iter()
        .filter(|(_, value)| *value != 0)
        .map(|(name, value)| format!("{name} {value:#x}"))
        .collect();
    shown.join(", ")
}

/// The substreams, in the order in which the stream has them.
struct Lists<'a> {
    header: &'a [u8],
    modules: &'a [u8],
    contributions: &'a [u8],
    sections: &'a [u8],
    files: &'a [u8],
    types: &'a [u8],
    edit: &'a [u8],
    streams: &'a [u8],
    rest: &'a [u8],
}

impl<'a> Lists<'a> {
    fn read(stream: &'a [u8]) -> Option<Self> {
        let mut from = Reader(stream);
        let header = from.take(64)?;
        // The sizes lie behind 24 bytes of versions and stream numbers.
        let mut sizes = Reader(header.get(24..)?);
        let [modules, contributions, sections, files, types] = [
            sizes.size()?,
            sizes.size()?,
            sizes.size()?,
            sizes.size()?,
            sizes.size()?,
        ];
        let _type_server = sizes.u32()?;
        let (streams, edit) = (sizes.size()?, sizes.size()?);
        Some(Self {
            header,
            modules: from.take(modules)?,
            contributions: from.take(contributions)?,
            sections: from.take(sections)?,
            files: from.take(files)?,
            types: from.take(types)?,
            edit: from.take(edit)?,
            streams: from.take(streams)?,
            rest: from.0,
        })
    }
}

/// The modules in `stream`.
pub(super) fn modules(stream: &[u8]) -> Option<Vec<Module>> {
    let mut list = Reader(Lists::read(stream)?.modules);
    let len = list.0.len();
    let mut out = Vec::new();
    while !list.0.is_empty() {
        let entry = list.take(64)?;
        let mut from = Reader(entry);
        let number = from.u32()?;
        let first = Contribution::read(&mut from)?.text();
        let (flags, stream) = (from.u16()?, from.u16()?);
        let others = [
            ("flags", flags.into()),
            ("stream", stream.into()),
            ("symbols", from.u32()?),
            ("C11 lines", from.u32()?),
            ("C13 lines", from.u32()?),
            ("files", from.u16()?.into()),
            ("padding", from.u16()?.into()),
            ("offset of the files", from.u32()?),
            ("source", from.u32()?),
            ("PDB", from.u32()?),
        ];
        let numbers = format!("number {number:#x}, {first}; {}", numbers_of(&others));
        out.push(Module {
            name: list.text()?,
            object: list.text()?,
            stream,
            entry: entry.to_vec(),
            numbers,
        });
        list.align(len)?;
    }
    Some(out)
}

/// Where the checksums of the data lie in `stream` for the contributions that
/// have no data: the first contribution of a module in its entry, and those in
/// the list of all of them.
pub(super) fn checksums_of_no_data(stream: &[u8]) -> Option<Vec<usize>> {
    let lists = Lists::read(stream)?;
    let mut out = Vec::new();
    let mut check = |at: usize, bytes: &[u8]| {
        let one = Contribution::read(&mut Reader(bytes))?;
        if one.field("size") == 0 || one.field("flags") & UNINITIALIZED != 0 {
            out.push(at.checked_add(CHECKSUM)?);
        }
        Some(())
    };
    let modules_at = lists.header.len();
    let mut list = Reader(lists.modules);
    while !list.0.is_empty() {
        let at = lists.modules.len().checked_sub(list.0.len())?;
        // The number of the module, then the contribution.
        let first = list.0.get(4..)?;
        check(modules_at.checked_add(at)?.checked_add(4)?, first)?;
        list.take(64)?;
        let (_name, _object) = (list.text()?, list.text()?);
        list.align(lists.modules.len())?;
    }
    let contributions_at = modules_at.checked_add(lists.modules.len())?;
    let mut list = Reader(lists.contributions);
    if !list.0.is_empty() {
        list.take(4)?;
    }
    while !list.0.is_empty() {
        let at = lists.contributions.len().checked_sub(list.0.len())?;
        let bytes = list.take(CONTRIBUTION)?;
        check(contributions_at.checked_add(at)?, bytes)?;
    }
    Some(out)
}

/// The parts of `stream`, whose modules are `modules`.
pub(super) fn of(stream: &[u8], modules: &[Module]) -> Option<Vec<Part>> {
    let lists = Lists::read(stream)?;
    let mut parts = vec![part(
        &format!("list of modules: header {}", numbers(lists.header)?),
        lists.header,
    )];
    for module in modules {
        let name = format!("entry of module {}: {}", module.name, module.numbers);
        parts.push(part(&name, &module.entry));
    }
    parts.extend(contributions(lists.contributions, modules)?);
    let (counts, entries) = lists
        .sections
        .split_at_checked(4)
        .unwrap_or((lists.sections, &[]));
    parts.push(part("number of sections", counts));
    for entry in entries.chunks(20) {
        parts.push(part(&format!("section {}", numbers(entry)?), entry));
    }
    parts.extend(source_files(lists.files)?);
    parts.push(part("type server map", lists.types));
    if !lists.edit.is_empty() {
        for name in files(lists.edit)? {
            let name = format!("name for edit and continue {name}");
            parts.push(part(&name, name.as_bytes()));
        }
    }
    parts.push(part("names for edit and continue", lists.edit));
    parts.push(part(
        &format!("further streams {}", numbers(lists.streams)?),
        lists.streams,
    ));
    parts.push(part("list of modules: the rest", lists.rest));
    Some(parts)
}

/// The numbers of 16 bits in `bytes`.
fn numbers(bytes: &[u8]) -> Option<String> {
    let mut from = Reader(bytes);
    let mut out = Vec::new();
    while from.0.len() > 1 {
        out.push(format!("{:x}", from.u16()?));
    }
    Some(out.join(" "))
}

/// The contributions: those without bytes in their object, each field of all
/// of them, and those of each module.
fn contributions(list: &[u8], modules: &[Module]) -> Option<Vec<Part>> {
    if list.is_empty() {
        return Some(Vec::new());
    }
    let mut list = Reader(list);
    let version = list.take(4)?;
    let mut parts = vec![part("version of the contributions", version)];
    let mut all = Vec::new();
    while !list.0.is_empty() {
        all.push(Contribution::read(&mut list)?);
    }
    let empty = |one: &&Contribution<'_>| one.field("flags") & UNINITIALIZED != 0;
    let (sum, mut bytes) = ("checksum of the data", Vec::new());
    let mut sums = BTreeSet::new();
    for one in all.iter().filter(empty) {
        sums.insert(one.field(sum));
        bytes.extend_from_slice(one.bytes);
    }
    let count = all.iter().filter(empty).count();
    let name = format!(
        "{count} contributions of zeroed data, {sum} {}",
        values(&sums)
    );
    parts.push(part(&name, &bytes));
    let names = all.first().map(|one| one.fields.map(|(name, _)| name));
    for name in names.into_iter().flatten() {
        let column: Vec<u32> = all.iter().map(|one| one.field(name)).collect();
        let bytes: Vec<u8> = column
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let distinct: BTreeSet<u32> = column.into_iter().collect();
        let name = format!("contributions, {name}: {}", values(&distinct));
        parts.push(part(&name, &bytes));
    }
    let mut by_module: BTreeMap<u32, Vec<&Contribution<'_>>> = BTreeMap::new();
    for one in &all {
        by_module.entry(one.field("module")).or_default().push(one);
    }
    for (module, of_module) in by_module {
        let index = usize::try_from(module).ok()?;
        let name = modules.get(index).map_or("none", |module| &module.name);
        let mut name = format!("contributions of module {name}: {}", of_module.len());
        if of_module.len() <= SHOWN {
            for one in &of_module {
                write!(name, "; {}", one.text()).ok()?;
            }
        }
        let bytes: Vec<u8> = of_module
            .iter()
            .flat_map(|one| one.bytes)
            .copied()
            .collect();
        parts.push(part(&name, &bytes));
    }
    Some(parts)
}

/// `distinct` as text, or how many they are.
fn values(distinct: &BTreeSet<u32>) -> String {
    if distinct.len() > SHOWN {
        return format!("{} values", distinct.len());
    }
    let shown: Vec<String> = distinct.iter().map(|value| format!("{value:#x}")).collect();
    shown.join(", ")
}

/// The source files of the modules: how many each has, where the name of each
/// lies, and the names in their order.
fn source_files(list: &[u8]) -> Option<Vec<Part>> {
    if list.is_empty() {
        return Some(Vec::new());
    }
    let mut list = Reader(list);
    let modules = usize::from(list.u16()?);
    let _names = list.u16()?;
    let bytes_of = |count: usize, size: usize| count.checked_mul(size);
    let indices = list.take(bytes_of(modules, 2)?)?;
    let counts = list.take(bytes_of(modules, 2)?)?;
    let mut each = Reader(counts);
    let mut total = 0_usize;
    while !each.0.is_empty() {
        total = total.checked_add(usize::from(each.u16()?))?;
    }
    let offsets = list.take(bytes_of(total, 4)?)?;
    Some(vec![
        part("numbers of the modules with source files", indices),
        part("counts of source files", counts),
        part(&format!("offsets of {total} source files"), offsets),
        part("names of the source files, in order", list.0),
    ])
}
