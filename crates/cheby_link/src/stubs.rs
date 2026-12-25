//! Stub shared libraries (D-2473, D-2755): for each library of
//! [`crate::glibc::Library`], an ELF shared object that defines the names
//! of the link's stubs at their versions and nothing else. `lld` reads
//! its dynamic symbols, their versions and its `DT_SONAME`, and so writes
//! the executable's `DT_NEEDED`, symbols and version needs as a link
//! against the real library would; nothing ever loads a stub.
//!
//! A stub is written by hand, a few sections that only a linker reads:
//! `.text` and `.data`, which the symbols point into and which hold no
//! bytes, `.dynsym`, `.dynstr`, `.gnu.version`, `.gnu.version_d` and
//! `.dynamic` with `DT_SONAME`, and `.shstrtab`. A data object has its
//! size and an aligned place in `.data`, so that a copy relocation, which
//! the linker makes from them, would be right. The bytes depend only on
//! the entries, so a link stays deterministic (D-934).

use std::collections::BTreeMap;

use crate::glibc::{Arch, Library, version_numbers};

/// One name a stub defines.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StubEntry {
    /// The name.
    pub name: String,
    /// Its version, or `None` for an unversioned name, which the
    /// executable then binds without a version need.
    pub version: Option<String>,
    /// The size of a data object, or `None` for a function.
    pub object_size: Option<u64>,
}

const SHT_PROGBITS: u32 = 1;
const SHT_STRTAB: u32 = 3;
const SHT_DYNAMIC: u32 = 6;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;
const SHT_GNU_VERDEF: u32 = 0x6fff_fffd;
const SHT_GNU_VERSYM: u32 = 0x6fff_ffff;
const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;
const STB_GLOBAL: u8 = 1;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const DT_NULL: u64 = 0;
const DT_SONAME: u64 = 14;
const VER_FLG_BASE: u16 = 1;
/// The version index of an unversioned global name.
const VER_NDX_GLOBAL: u16 = 1;

/// The section indexes, in the order of the section header table.
const TEXT: u16 = 1;
const DATA: u16 = 2;
const DYNSYM: u32 = 3;
const DYNSTR: u32 = 4;
const SECTION_COUNT: usize = 9;
const SHSTRTAB: u16 = 8;

/// The stub of `library` for `arch`, defining `entries` (module
/// documentation). The entries are written sorted by name, and the
/// versions in their numeric order after the base version, whatever order
/// they come in.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one file written in order: its tables, then one header per section"
)]
pub fn stub_library(library: Library, arch: Arch, entries: &[StubEntry]) -> Vec<u8> {
    let soname = library.soname(arch);
    let mut entries: Vec<&StubEntry> = entries.iter().collect();
    entries.sort();
    entries.dedup_by(|a, b| a.name == b.name);
    let mut versions: Vec<&str> = entries
        .iter()
        .filter_map(|e| e.version.as_deref())
        .collect();
    versions.sort_by_key(|v| (version_numbers(v), *v));
    versions.dedup();
    // Version index 1 is the base version, named after the library; the
    // others follow from 2.
    let version_index: BTreeMap<&str, u16> = versions
        .iter()
        .zip(2_u16..)
        .map(|(version, index)| (*version, index))
        .collect();

    let mut dynstr = Strings::default();
    let soname_offset = dynstr.add(soname);
    let version_offsets: Vec<u32> = versions.iter().map(|v| dynstr.add(v)).collect();

    // .dynsym and .gnu.version.
    let mut dynsym = vec![0_u8; 24];
    let mut versym = vec![0_u8; 2];
    let mut data_size: u64 = 0;
    for entry in &entries {
        let name = dynstr.add(&entry.name);
        let (kind, section, value, size) = match entry.object_size {
            Some(size) => {
                let value = data_size.next_multiple_of(8);
                data_size = value.saturating_add(size);
                (STT_OBJECT, DATA, value, size)
            }
            None => (STT_FUNC, TEXT, 0, 0),
        };
        dynsym.extend(name.to_le_bytes());
        dynsym.push((STB_GLOBAL << 4) | kind);
        dynsym.push(0);
        dynsym.extend(section.to_le_bytes());
        dynsym.extend(value.to_le_bytes());
        dynsym.extend(size.to_le_bytes());
        let index = entry
            .version
            .as_deref()
            .and_then(|v| version_index.get(v).copied())
            .unwrap_or(VER_NDX_GLOBAL);
        versym.extend(index.to_le_bytes());
    }

    // .gnu.version_d: the base, then each version, one name each.
    let mut verdef = Vec::new();
    let definitions: Vec<(u16, u16, &str, u32)> =
        std::iter::once((VER_FLG_BASE, 1, soname, soname_offset))
            .chain(
                versions
                    .iter()
                    .zip(&version_offsets)
                    .zip(2_u16..)
                    .map(|((name, offset), index)| (0, index, *name, *offset)),
            )
            .collect();
    let verdef_count = u32::try_from(definitions.len()).unwrap_or(u32::MAX);
    for (position, &(flags, index, name, offset)) in (1_usize..).zip(&definitions) {
        let last = position == definitions.len();
        verdef.extend(1_u16.to_le_bytes());
        verdef.extend(flags.to_le_bytes());
        verdef.extend(index.to_le_bytes());
        verdef.extend(1_u16.to_le_bytes());
        verdef.extend(elf_hash(name).to_le_bytes());
        verdef.extend(20_u32.to_le_bytes());
        verdef.extend((if last { 0_u32 } else { 28 }).to_le_bytes());
        verdef.extend(offset.to_le_bytes());
        verdef.extend(0_u32.to_le_bytes());
    }

    // .dynamic.
    let mut dynamic = Vec::new();
    for (tag, value) in [(DT_SONAME, u64::from(soname_offset)), (DT_NULL, 0)] {
        dynamic.extend(tag.to_le_bytes());
        dynamic.extend(value.to_le_bytes());
    }

    let mut shstrtab = Strings::default();
    let names = [
        ".text",
        ".data",
        ".dynsym",
        ".dynstr",
        ".gnu.version",
        ".gnu.version_d",
        ".dynamic",
        ".shstrtab",
    ]
    .map(|name| shstrtab.add(name));

    // The file: the header, then each section's bytes, aligned, then the
    // section header table.
    let mut out = vec![0_u8; 64];
    let place = |out: &mut Vec<u8>, bytes: &[u8], align: usize| -> u64 {
        out.resize(out.len().next_multiple_of(align), 0);
        let offset = len64(out);
        out.extend(bytes);
        offset
    };
    let dynsym_offset = place(&mut out, &dynsym, 8);
    let dynstr_offset = place(&mut out, &dynstr.bytes, 1);
    let versym_offset = place(&mut out, &versym, 2);
    let verdef_offset = place(&mut out, &verdef, 4);
    let dynamic_offset = place(&mut out, &dynamic, 8);
    let shstrtab_offset = place(&mut out, &shstrtab.bytes, 1);
    let end = place(&mut out, &[], 8);
    let headers: [SectionHeader; SECTION_COUNT] = [
        SectionHeader::default(),
        SectionHeader {
            name: names[0],
            kind: SHT_PROGBITS,
            flags: SHF_ALLOC | SHF_EXECINSTR,
            offset: end,
            align: 16,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[1],
            kind: SHT_NOBITS,
            flags: SHF_ALLOC | SHF_WRITE,
            offset: end,
            size: data_size,
            align: 8,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[2],
            kind: SHT_DYNSYM,
            flags: SHF_ALLOC,
            offset: dynsym_offset,
            size: len64(&dynsym),
            link: DYNSTR,
            // The first global symbol: only the null symbol is local.
            info: 1,
            align: 8,
            entry_size: 24,
        },
        SectionHeader {
            name: names[3],
            kind: SHT_STRTAB,
            flags: SHF_ALLOC,
            offset: dynstr_offset,
            size: len64(&dynstr.bytes),
            align: 1,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[4],
            kind: SHT_GNU_VERSYM,
            flags: SHF_ALLOC,
            offset: versym_offset,
            size: len64(&versym),
            link: DYNSYM,
            align: 2,
            entry_size: 2,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[5],
            kind: SHT_GNU_VERDEF,
            flags: SHF_ALLOC,
            offset: verdef_offset,
            size: len64(&verdef),
            link: DYNSTR,
            info: verdef_count,
            align: 4,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[6],
            kind: SHT_DYNAMIC,
            flags: SHF_ALLOC | SHF_WRITE,
            offset: dynamic_offset,
            size: len64(&dynamic),
            link: DYNSTR,
            align: 8,
            entry_size: 16,
            ..SectionHeader::default()
        },
        SectionHeader {
            name: names[7],
            kind: SHT_STRTAB,
            offset: shstrtab_offset,
            size: len64(&shstrtab.bytes),
            align: 1,
            ..SectionHeader::default()
        },
    ];
    for header in &headers {
        header.write(&mut out);
    }

    // The ELF header.
    let mut header = Vec::with_capacity(64);
    header.extend(b"\x7fELF");
    // 64-bit, little-endian, version 1, System V, ABI version 0.
    header.extend([2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // ET_DYN, the machine, version 1, no entry, no program headers.
    header.extend(3_u16.to_le_bytes());
    header.extend(arch.machine().to_le_bytes());
    header.extend(1_u32.to_le_bytes());
    header.extend(0_u64.to_le_bytes());
    header.extend(0_u64.to_le_bytes());
    header.extend(end.to_le_bytes());
    header.extend(0_u32.to_le_bytes());
    header.extend(64_u16.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(0_u16.to_le_bytes());
    header.extend(64_u16.to_le_bytes());
    header.extend(
        u16::try_from(SECTION_COUNT)
            .unwrap_or(u16::MAX)
            .to_le_bytes(),
    );
    header.extend(SHSTRTAB.to_le_bytes());
    out.splice(0..64, header);
    out
}

/// The length of `bytes` as a file's offsets and sizes hold it.
fn len64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// A string table: a leading NUL, then each name once.
#[derive(Default)]
struct Strings {
    bytes: Vec<u8>,
    offsets: BTreeMap<String, u32>,
}

impl Strings {
    fn add(&mut self, name: &str) -> u32 {
        if self.bytes.is_empty() {
            self.bytes.push(0);
        }
        if let Some(&offset) = self.offsets.get(name) {
            return offset;
        }
        let offset = u32::try_from(self.bytes.len()).unwrap_or(u32::MAX);
        self.bytes.extend(name.as_bytes());
        self.bytes.push(0);
        self.offsets.insert(name.to_owned(), offset);
        offset
    }
}

/// An `Elf64_Shdr`.
#[derive(Default)]
struct SectionHeader {
    name: u32,
    kind: u32,
    flags: u64,
    offset: u64,
    size: u64,
    link: u32,
    info: u32,
    align: u64,
    entry_size: u64,
}

impl SectionHeader {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend(self.name.to_le_bytes());
        out.extend(self.kind.to_le_bytes());
        out.extend(self.flags.to_le_bytes());
        // The address: nothing loads a stub.
        out.extend(0_u64.to_le_bytes());
        out.extend(self.offset.to_le_bytes());
        out.extend(self.size.to_le_bytes());
        out.extend(self.link.to_le_bytes());
        out.extend(self.info.to_le_bytes());
        out.extend(self.align.to_le_bytes());
        out.extend(self.entry_size.to_le_bytes());
    }
}

/// The System V hash of a version name, `vd_hash`.
fn elf_hash(name: &str) -> u32 {
    let mut hash: u32 = 0;
    for &byte in name.as_bytes() {
        hash = (hash << 4).wrapping_add(u32::from(byte));
        let high = hash & 0xf000_0000;
        if high != 0 {
            hash ^= high >> 24;
        }
        hash &= !high;
    }
    hash
}
