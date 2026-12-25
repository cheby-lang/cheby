//! A runtime archive for Windows without its debug sections (D-3241). `cl`
//! and `rustc` write `.debug$S` and the like into each object, `cl` also
//! without debug info, and they hold the object's own absolute path. A linker
//! would copy that path and the runtime's lines into a PDB (D-3213).
//!
//! `cargo xtask dist` strips the archive of a release and of a pack, in place
//! of the system's `strip`. A link strips the archive of a development build
//! and finds nothing to do in the others (D-3222).
//!
//! The archive keeps its members, their order and its index; only the offsets
//! change. A member keeps its file name without the directory, since `lib`
//! and `rustc` take over the path that a build script gave them, and a PDB
//! names the members it links. An object keeps its section headers, with no
//! contents in those of the debug sections, so that its symbols still name the
//! right sections, and all of its other sections, the unwind data of its
//! functions among them. An import object of a system library, and a member
//! that is no object for x86-64 or arm64, stays as it is.

/// What every archive starts with.
const MAGIC: &[u8] = b"!<arch>\n";
/// The size of a member's header, and where its fields are.
const HEADER: usize = 60;
const NAME_FIELD: std::ops::Range<usize> = 0..16;
const SIZE_FIELD: std::ops::Range<usize> = 48..58;
/// The name of the member with the names that do not fit into a header.
const LONG_NAMES: &[u8] = b"//";

/// How the names of the debug sections start: `.debug$S`, `.debug$T` and
/// others.
const DEBUG: &[u8] = b".debug$";

/// The size of a section's header and of a relocation.
const SECTION: usize = 40;
const RELOCATION: usize = 10;
/// A section with more than 65,534 relocations: the first one holds the count.
const MANY_RELOCATIONS: u32 = 0x0100_0000;

/// `archive`, a library of COFF objects, without the objects' debug sections,
/// or `None` when it is as this function leaves an archive.
///
/// # Errors
///
/// What is wrong with an archive or an object that is malformed.
pub fn strip_archive(archive: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let members = members(archive)?;
    let mut names = Names::of(&members)?;
    let mut out = MAGIC.to_vec();
    // Where each member was and is.
    let mut moved = std::collections::BTreeMap::new();
    let mut indexes = Vec::new();
    for member in &members {
        let to = out.len();
        moved.insert(member.at, to);
        let bytes = if member.name() == LONG_NAMES {
            std::mem::take(&mut names.table)
        } else if member.is_special() {
            if member.name() == b"/" {
                indexes.push(add(to, HEADER)?);
            }
            member.bytes.to_vec()
        } else {
            strip_object(member.bytes)
                .map_err(|e| format!("the member at byte {}: {e}", member.at))?
        };
        let mut header = member.header.to_vec();
        if let Some(name) = names.fields.get(&member.at) {
            set_field(&mut header, NAME_FIELD, name)?;
        }
        set_field(&mut header, SIZE_FIELD, bytes.len().to_string().as_bytes())?;
        out.extend(header);
        out.extend(&bytes);
        if bytes.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    let offset = |old: u32| -> Result<u32, String> {
        let old = usize::try_from(old).map_err(|e| e.to_string())?;
        let new = moved
            .get(&old)
            .ok_or_else(|| format!("the index names byte {old}, where no member starts"))?;
        u32::try_from(*new).map_err(|e| e.to_string())
    };
    // The first index is GNU's, with the offset of each symbol's member, and
    // the second Microsoft's, with the offset of each member.
    match *indexes.as_slice() {
        [] => {}
        [first] => patch(
            &mut out,
            first,
            u32::from_be_bytes,
            u32::to_be_bytes,
            offset,
        )?,
        [first, second] => {
            patch(
                &mut out,
                first,
                u32::from_be_bytes,
                u32::to_be_bytes,
                offset,
            )?;
            patch(
                &mut out,
                second,
                u32::from_le_bytes,
                u32::to_le_bytes,
                offset,
            )?;
        }
        _ => return Err("the archive has more than two indexes".to_owned()),
    }
    Ok((out != archive).then_some(out))
}

/// Rewrites the offsets of the index at `at`: a count, and that many offsets.
fn patch(
    out: &mut [u8],
    at: usize,
    from: fn([u8; 4]) -> u32,
    to: fn(u32) -> [u8; 4],
    offset: impl Fn(u32) -> Result<u32, String>,
) -> Result<(), String> {
    let word = |out: &[u8], at: usize| {
        array::<4>(out, at)
            .map(from)
            .ok_or_else(|| "the index is cut off".to_owned())
    };
    let mut at = at;
    for _ in 0..word(out, at)? {
        at = add(at, 4)?;
        let new = to(offset(word(out, at)?)?);
        put(out, at, &new)?;
    }
    Ok(())
}

/// Writes `text` into a field of a member's header, with spaces after it.
fn set_field(header: &mut [u8], field: std::ops::Range<usize>, text: &[u8]) -> Result<(), String> {
    let field = header.get_mut(field).ok_or(TOO_LARGE)?;
    field.fill(b' ');
    field
        .get_mut(..text.len())
        .ok_or(TOO_LARGE)?
        .copy_from_slice(text);
    Ok(())
}

/// One member of an archive.
struct Member<'a> {
    /// The offset of its header.
    at: usize,
    header: &'a [u8],
    bytes: &'a [u8],
}

impl<'a> Member<'a> {
    /// The header's field for the name, without the spaces after it.
    fn name(&self) -> &'a [u8] {
        self.header
            .get(NAME_FIELD)
            .unwrap_or_default()
            .trim_ascii_end()
    }

    /// Whether it is an index or the long names, and no object.
    fn is_special(&self) -> bool {
        let name = self.name();
        name.starts_with(b"/") && !name.get(1).is_some_and(u8::is_ascii_digit)
    }
}

/// The members' names without directories.
struct Names {
    /// The contents of the member with the long names.
    table: Vec<u8>,
    /// The field for the name of each object, by the object's offset.
    fields: std::collections::BTreeMap<usize, Vec<u8>>,
}

impl Names {
    fn of(members: &[Member<'_>]) -> Result<Self, String> {
        let old = members
            .iter()
            .find(|member| member.name() == LONG_NAMES)
            .map_or([].as_slice(), |member| member.bytes);
        let mut table = Vec::new();
        let mut fields = std::collections::BTreeMap::new();
        for member in members.iter().filter(|member| !member.is_special()) {
            let field = member.name();
            let new = if let Some(offset) = field.strip_prefix(b"/") {
                let rest = std::str::from_utf8(offset)
                    .ok()
                    .and_then(|offset| old.get(offset.parse::<usize>().ok()?..))
                    .ok_or_else(|| format!("the member at byte {} has no name", member.at))?;
                // A NUL ends a name, and a slash and a line feed in GNU's form.
                let name = rest.split(|byte| matches!(byte, 0 | b'\n')).next();
                let offset = table.len();
                table.extend(file_name(name.unwrap_or_default()));
                table.push(0);
                format!("/{offset}").into_bytes()
            } else {
                [file_name(field), b"/"].concat()
            };
            fields.insert(member.at, new);
        }
        Ok(Self { table, fields })
    }
}

/// The last part of the path `name`, which a slash may end.
fn file_name(name: &[u8]) -> &[u8] {
    let name = name.strip_suffix(b"/").unwrap_or(name);
    name.rsplit(|byte| matches!(byte, b'/' | b'\\'))
        .next()
        .unwrap_or(name)
}

fn members(archive: &[u8]) -> Result<Vec<Member<'_>>, String> {
    if !archive.starts_with(MAGIC) {
        return Err("it is no archive".to_owned());
    }
    let mut out = Vec::new();
    let mut at = MAGIC.len();
    while at < archive.len() {
        let cut_off = || format!("the member at byte {at} is cut off");
        let start = add(at, HEADER)?;
        let header = archive.get(at..start).ok_or_else(cut_off)?;
        let size = header
            .get(SIZE_FIELD)
            .and_then(|field| std::str::from_utf8(field).ok())
            .and_then(|field| field.trim_end().parse::<usize>().ok())
            .ok_or_else(|| format!("the member at byte {at} has no size"))?;
        let end = add(start, size)?;
        let bytes = archive.get(start..end).ok_or_else(cut_off)?;
        out.push(Member { at, header, bytes });
        at = add(end, size % 2)?;
    }
    Ok(out)
}

/// The parts of an object's header that a copy needs: where the section
/// headers start, how many there are, and where the header names the symbol
/// table.
struct Layout {
    sections_at: usize,
    sections: usize,
    symbols_field: usize,
    symbol: usize,
}

/// The layout of `object`, or `None` for an import object and for bytes that
/// are no object.
fn layout(object: &[u8]) -> Result<Option<Layout>, String> {
    let short = |at| array::<2>(object, at).map(u16::from_le_bytes);
    match (short(0), short(2), short(4)) {
        // `/bigobj` has version 2, and an import object version 0.
        (Some(0), Some(0xffff), Some(2)) => Ok(Some(Layout {
            sections_at: 56,
            sections: size(object, 44)?,
            symbols_field: 48,
            symbol: 20,
        })),
        (Some(0), Some(0xffff), _) => Ok(None),
        // x86-64, arm64, and an object that fits every machine.
        (Some(0x8664 | 0xaa64 | 0), Some(sections), _) => Ok(Some(Layout {
            sections_at: add(20, short(16).unwrap_or(0).into())?,
            sections: sections.into(),
            symbols_field: 8,
            symbol: 18,
        })),
        _ => Ok(None),
    }
}

/// `object` without the contents of its debug sections.
fn strip_object(object: &[u8]) -> Result<Vec<u8>, String> {
    let Some(layout) = layout(object)? else {
        return Ok(object.to_vec());
    };
    let table = layout.sections.checked_mul(SECTION).ok_or(TOO_LARGE)?;
    let mut out = part(object, 0, add(layout.sections_at, table)?)?.to_vec();
    for index in 0..layout.sections {
        let header = index
            .checked_mul(SECTION)
            .and_then(|offset| offset.checked_add(layout.sections_at))
            .ok_or(TOO_LARGE)?;
        let field = |offset: usize| add(header, offset);
        let (raw_size, raw_at) = (field(16)?, field(20)?);
        let (relocations_at, lines_at) = (field(24)?, field(28)?);
        let (relocations, lines) = (field(32)?, field(34)?);
        let flags_at = field(36)?;
        let flags = word(object, flags_at)?;
        // Line numbers are debug info too, and nothing writes them any more.
        put(&mut out, lines_at, &[0; 4])?;
        put(&mut out, lines, &[0; 2])?;
        if part(object, header, 8)?.starts_with(DEBUG) {
            put(&mut out, raw_size, &[0; 4])?;
            put(&mut out, raw_at, &[0; 4])?;
            put(&mut out, relocations_at, &[0; 4])?;
            put(&mut out, relocations, &[0; 2])?;
            put(
                &mut out,
                flags_at,
                &(flags & !MANY_RELOCATIONS).to_le_bytes(),
            )?;
            continue;
        }
        let from = size(object, raw_at)?;
        if from != 0 {
            let bytes = part(object, from, size(object, raw_size)?)?;
            append(&mut out, raw_at, bytes)?;
        }
        let from = size(object, relocations_at)?;
        if from != 0 {
            let count = array::<2>(object, relocations).map_or(0, u16::from_le_bytes);
            let count = if flags & MANY_RELOCATIONS != 0 {
                size(object, from)?
            } else {
                count.into()
            };
            let bytes = part(
                object,
                from,
                count.checked_mul(RELOCATION).ok_or(TOO_LARGE)?,
            )?;
            append(&mut out, relocations_at, bytes)?;
        }
    }
    // The symbols, and the strings of long names behind them.
    let from = size(object, layout.symbols_field)?;
    if from != 0 {
        let count = size(object, add(layout.symbols_field, 4)?)?;
        let symbols = count.checked_mul(layout.symbol).ok_or(TOO_LARGE)?;
        let strings = array::<4>(object, add(from, symbols)?)
            .map_or(Ok(0), |size| usize::try_from(u32::from_le_bytes(size)))
            .map_err(|e| e.to_string())?;
        let bytes = part(object, from, add(symbols, strings)?)?;
        append(&mut out, layout.symbols_field, bytes)?;
    }
    Ok(out)
}

const TOO_LARGE: &str = "an offset is too large";

/// Appends `bytes` to `out` at a multiple of four, and writes where into the
/// field at `field`.
fn append(out: &mut Vec<u8>, field: usize, bytes: &[u8]) -> Result<(), String> {
    out.resize(out.len().next_multiple_of(4), 0);
    let at = u32::try_from(out.len()).map_err(|e| e.to_string())?;
    put(out, field, &at.to_le_bytes())?;
    out.extend(bytes);
    Ok(())
}

fn add(a: usize, b: usize) -> Result<usize, String> {
    a.checked_add(b).ok_or_else(|| TOO_LARGE.to_owned())
}

/// The `N` bytes at `at`.
fn array<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

/// The `len` bytes at `at`.
fn part(bytes: &[u8], at: usize, len: usize) -> Result<&[u8], String> {
    bytes
        .get(at..add(at, len)?)
        .ok_or_else(|| format!("it is cut off at byte {at}"))
}

fn word(bytes: &[u8], at: usize) -> Result<u32, String> {
    array(bytes, at)
        .map(u32::from_le_bytes)
        .ok_or_else(|| format!("it is cut off at byte {at}"))
}

/// The word at `at` as a size or an offset.
fn size(bytes: &[u8], at: usize) -> Result<usize, String> {
    usize::try_from(word(bytes, at)?).map_err(|e| e.to_string())
}

/// Writes `new` at `at`.
fn put(bytes: &mut [u8], at: usize, new: &[u8]) -> Result<(), String> {
    bytes
        .get_mut(at..add(at, new.len())?)
        .ok_or_else(|| format!("it is cut off at byte {at}"))?
        .copy_from_slice(new);
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]
mod tests {
    use object::read::archive::ArchiveFile;
    use object::write::{Object, Relocation, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, Object as _, ObjectSection as _, ObjectSymbol as _,
        RelocationFlags, SectionKind, SymbolFlags, SymbolKind, SymbolScope, pe,
    };

    use super::{strip_archive, strip_object};

    const PATH: &[u8] = br"D:\a\cheby\cheby\target\one.obj";

    /// An object that defines `name`, whose code refers to `other`, with a
    /// debug section that holds [`PATH`] and refers to the function.
    fn made(name: &str, other: &str, architecture: Architecture) -> Vec<u8> {
        let mut object = Object::new(BinaryFormat::Coff, architecture, Endianness::Little);
        let debug = object.add_section(vec![], b".debug$S".to_vec(), SectionKind::Debug);
        object.append_section_data(debug, PATH, 1);
        let text = object.add_section(vec![], b".text$mn".to_vec(), SectionKind::Text);
        object.append_section_data(text, &[0x90; 13], 16);
        // Unwind data as a compiler writes it, with a symbol of its own.
        let pdata = object.add_section(vec![], b".pdata".to_vec(), SectionKind::ReadOnlyData);
        object.append_section_data(pdata, &[0; 12], 4);
        let xdata = object.add_section(vec![], b".xdata".to_vec(), SectionKind::ReadOnlyData);
        object.append_section_data(xdata, &[1, 0, 0, 0], 4);
        let mut symbol = |name: &str, section| {
            object.add_symbol(Symbol {
                name: name.into(),
                value: 0,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Linkage,
                weak: false,
                section,
                flags: SymbolFlags::None,
            })
        };
        let function = symbol(name, SymbolSection::Section(text));
        let other = symbol(other, SymbolSection::Undefined);
        let unwind = symbol(&format!("$unwind${name}"), SymbolSection::Section(xdata));
        let typ = if architecture == Architecture::X86_64 {
            pe::IMAGE_REL_AMD64_ADDR32NB
        } else {
            pe::IMAGE_REL_ARM64_ADDR32NB
        };
        for (section, offset, symbol) in [
            (debug, 0, function),
            (text, 4, other),
            (text, 8, function),
            (pdata, 0, function),
            (pdata, 8, unwind),
        ] {
            object
                .add_relocation(
                    section,
                    Relocation {
                        offset,
                        symbol,
                        addend: 0,
                        flags: RelocationFlags::Coff { typ },
                    },
                )
                .unwrap();
        }
        object.write().unwrap()
    }

    fn holds_path(bytes: &[u8]) -> bool {
        bytes.windows(PATH.len()).any(|window| window == PATH)
    }

    /// The sections with their contents and relocations, and the symbols with
    /// their sections.
    fn shape(object: &[u8]) -> (Vec<String>, Vec<String>) {
        let file = object::File::parse(object).unwrap();
        let name = |index| {
            file.symbol_by_index(index)
                .unwrap()
                .name()
                .unwrap()
                .to_owned()
        };
        let sections = file
            .sections()
            .map(|section| {
                let relocations: Vec<_> = section
                    .relocations()
                    .map(|(offset, relocation)| {
                        let object::RelocationTarget::Symbol(index) = relocation.target() else {
                            panic!("{relocation:?}");
                        };
                        (offset, name(index))
                    })
                    .collect();
                format!(
                    "{} {:?} {relocations:?}",
                    section.name().unwrap(),
                    section.data().unwrap()
                )
            })
            .collect();
        let symbols = file
            .symbols()
            .map(|symbol| format!("{} {:?}", symbol.name().unwrap(), symbol.section()))
            .collect();
        (sections, symbols)
    }

    // @decisions: D-3241, D-3222
    #[test]
    fn strip_keeps_all_but_the_debug_sections() {
        for architecture in [Architecture::X86_64, Architecture::Aarch64] {
            let long = "a_function_whose_name_is_in_the_table_of_strings";
            let object = made(long, "other", architecture);
            assert!(holds_path(&object));
            let stripped = strip_object(&object).unwrap();
            assert!(!holds_path(&stripped) && stripped.len() < object.len());
            let ((mut sections, symbols), after) = (shape(&object), shape(&stripped));
            let debug = sections
                .iter_mut()
                .find(|s| s.starts_with(".debug$S"))
                .unwrap();
            ".debug$S [] []".clone_into(debug);
            assert_eq!((&sections, &symbols), (&after.0, &after.1));
            for kept in [".text$mn", ".pdata", ".xdata"] {
                assert!(sections.iter().any(|s| s.starts_with(kept)), "{sections:?}");
            }
            assert!(
                symbols.iter().any(|s| s.contains("$unwind$")),
                "{symbols:?}"
            );
            assert_eq!(strip_object(&stripped).unwrap(), stripped);
        }
    }

    /// An object that is cut off is an error. An import object and a member
    /// that is no object are kept.
    // @decisions: D-3241, D-3222
    #[test]
    fn strip_of_other_objects() {
        let object = made("one", "two", Architecture::X86_64);
        let half = &object[..object.len() / 2];
        assert!(strip_object(half).unwrap_err().contains("cut off"));
        let import = [&[0, 0, 0xff, 0xff, 0, 0, 0x64, 0x86], [7; 30].as_slice()].concat();
        assert_eq!(strip_object(&import).unwrap(), import);
        assert_eq!(
            strip_object(b"\x7fELF and more").unwrap(),
            b"\x7fELF and more"
        );
    }

    /// An archive as `rustc` writes it: GNU's index, Microsoft's, the long
    /// names, and the objects.
    fn archive(members: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let header = |name: &str, size: usize| {
            format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 644).into_bytes()
        };
        let pad = |bytes: &mut Vec<u8>| bytes.resize(bytes.len().next_multiple_of(2), b'\n');
        let names: Vec<u8> = members
            .iter()
            .flat_map(|(name, _)| [name.as_bytes(), &[0]].concat())
            .collect();
        let count = members.len();
        let long = b"C:\\Users\\me\\a_long_name_of_a_member.obj\0/home/me/x.o\0";
        let mut at = 8
            + (60 + 4 + 4 * count + names.len()).next_multiple_of(2)
            + (60 + 8 + 6 * count + names.len()).next_multiple_of(2)
            + (60 + long.len()).next_multiple_of(2);
        let mut offsets = Vec::new();
        for (_, bytes) in members {
            offsets.push(u32::try_from(at).unwrap());
            at += (60 + bytes.len()).next_multiple_of(2);
        }
        let number = u32::try_from(count).unwrap();
        let mut first = number.to_be_bytes().to_vec();
        first.extend(offsets.iter().flat_map(|at| at.to_be_bytes()));
        first.extend(&names);
        let mut second = number.to_le_bytes().to_vec();
        second.extend(offsets.iter().flat_map(|at| at.to_le_bytes()));
        second.extend(number.to_le_bytes());
        second.extend((1..=number).flat_map(|n| u16::try_from(n).unwrap().to_le_bytes()));
        second.extend(&names);
        let mut out = b"!<arch>\n".to_vec();
        for (name, bytes) in [("/", first), ("/", second), ("//", long.to_vec())] {
            out.extend(header(name, bytes.len()));
            out.extend(bytes);
            pad(&mut out);
        }
        for (name, (_, bytes)) in ["/0", "/40", "a.obj/"].into_iter().zip(members) {
            out.extend(header(name, bytes.len()));
            out.extend(bytes);
            pad(&mut out);
        }
        out
    }

    /// Each symbol of the archive's index with the member that has it.
    fn index(archive: &[u8]) -> Vec<(String, Vec<u8>)> {
        let file = ArchiveFile::parse(archive).unwrap();
        file.symbols()
            .unwrap()
            .unwrap()
            .map(|symbol| {
                let symbol = symbol.unwrap();
                let member = file.member(symbol.offset()).unwrap();
                let name = String::from_utf8(symbol.name().to_vec()).unwrap();
                (name, member.data(archive).unwrap().to_vec())
            })
            .collect()
    }

    // @decisions: D-3241, D-3222
    #[test]
    fn strip_moves_the_members_of_an_archive() {
        let members = [
            ("one", made("one", "two", Architecture::X86_64)),
            ("two", made("two", "three", Architecture::X86_64)),
            ("three", made("three", "one", Architecture::X86_64)),
        ];
        let before = archive(&members);
        let after = strip_archive(&before).unwrap().unwrap();
        assert!(holds_path(&before) && !holds_path(&after));
        let expected: Vec<_> = members
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), strip_object(bytes).unwrap()))
            .collect();
        assert_eq!(index(&after), expected);
        // GNU's index: the same symbols lead to the same members.
        let at = |place: usize| {
            let bytes = after[place..place + 4].try_into().unwrap();
            u64::from(u32::from_be_bytes(bytes))
        };
        let file = ArchiveFile::parse(after.as_slice()).unwrap();
        let names: Vec<_> = file
            .members()
            .map(|member| String::from_utf8(member.unwrap().name().to_vec()).unwrap())
            .collect();
        assert_eq!(names, ["a_long_name_of_a_member.obj", "x.o", "a.obj"]);
        assert_eq!(at(68), 3);
        for (place, (_, bytes)) in [72, 76, 80].into_iter().zip(&expected) {
            let offset = object::read::archive::ArchiveOffset(at(place));
            assert_eq!(
                file.member(offset).unwrap().data(after.as_slice()).unwrap(),
                bytes
            );
        }
        // Nothing is left to do, so a link takes the archive as it is.
        assert_eq!(strip_archive(&after).unwrap(), None);
        assert!(strip_archive(b"no archive").is_err());
    }
}
