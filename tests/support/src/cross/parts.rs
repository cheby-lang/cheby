//! What an executable consists of, with a hash of each part (D-3246): the
//! comparison of the executables that several hosts built for one platform
//! reads these, so no job needs the executables of all of them, and a
//! difference has a place.
//!
//! The first part is the whole file. The parts after it are the file's
//! sections in the order of their bytes, what lies between them, and the
//! files that `cheby build` writes beside it: those of the `.dSYM` for macOS
//! and the PDB for Windows. Together they hold every byte. A PDB is taken
//! apart too ([`super::pdb`]). With a PDB, the last parts are the executable and
//! the PDB without what the build of `lld` decides, which [`excused()`] reads.

use std::fmt::Write as _;
use std::fs;
use std::hash::Hasher as _;
use std::path::{Path, PathBuf};

use object::{Object as _, ObjectSection as _, ObjectSegment as _};
use siphasher::sip128::{Hasher128 as _, SipHasher13};

use super::pdb;
use crate::pe;

/// The name of the first part.
pub const WHOLE: &str = "the whole file";
/// The names of the last parts of an executable with a PDB: how many of the
/// PDB's checksums of no data are `0xffffffff`, and the PDB and the executable
/// with those and the hashes that follow from them set to 0 (D-3272).
const ONES: &str = "the PDB's checksums of no data that are 0xffffffff: ";
const NEUTRAL_PDB: &str = "the PDB without its hash and with every checksum of no data 0";
const NEUTRAL: &str = "the whole file without the hashes that follow from the PDB";

/// What the name of a part starts with that stands for a file's name (D-3275).
const FILE: &str = "the file ";

/// A part of an executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The section's name, or what the part is.
    pub name: String,
    pub size: usize,
    /// SipHash-1-3 128 of its bytes, in hex digits.
    pub hash: String,
}

impl Part {
    pub(super) fn new(name: impl Into<String>, bytes: &[u8]) -> Self {
        let mut hasher = SipHasher13::new();
        hasher.write(bytes);
        Self {
            name: name.into(),
            size: bytes.len(),
            hash: format!("{:032x}", hasher.finish128().as_u128()),
        }
    }
}

/// The parts of the executable `path`.
///
/// # Errors
///
/// A file that cannot be read or is no executable.
pub fn of(path: &Path) -> Result<Vec<Part>, String> {
    let executable = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut parts = of_bytes(&executable).map_err(|e| format!("{}: {e}", path.display()))?;
    let beside = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    // `cheby_link::pdb::file_name`: `app.pdb` for both `app.exe` and `app`.
    let exe = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    let file = if exe {
        path.with_extension("pdb")
    } else {
        beside(".pdb")
    };
    if file.is_file() {
        let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let error = |e: String| format!("{}: {e}", file.display());
        parts.extend(pdb::of(&bytes).map_err(error)?);
        let neutral = pdb::neutral(&bytes).map_err(error)?;
        let bare = pe::without_hashes(&executable, neutral.hash)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        parts.push(Part::new(format!("{ONES}{}", neutral.ones), &[]));
        parts.push(Part::new(NEUTRAL_PDB, &neutral.bytes));
        parts.push(Part::new(NEUTRAL, &bare));
    }
    let bundle = beside(".dSYM");
    if bundle.is_dir() {
        let mut files = Vec::new();
        files_under(&bundle, "", &mut files)?;
        files.sort();
        for name in files {
            let file = bundle.join(&name);
            let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            parts.push(Part::new(format!(".dSYM/{name}"), &bytes));
        }
    }
    Ok(parts)
}

/// The parts of the one executable that `cheby build` wrote into `package`
/// without `-o`, then a part without bytes for the name of each file under
/// `build/` there (D-3275).
///
/// # Errors
///
/// No executable or more than one, and those of [`of()`].
pub fn of_package(package: &Path) -> Result<Vec<Part>, String> {
    let mut files = Vec::new();
    files_under(&package.join("build"), "build/", &mut files)?;
    files.sort();
    let executables: Vec<&String> = files
        .iter()
        .filter(|file| {
            let pdb = Path::new(file).extension().is_some_and(|e| e == "pdb");
            !pdb && !file.contains(".dSYM/")
        })
        .collect();
    let [executable] = executables.as_slice() else {
        return Err(format!(
            "{}: a build wrote {} executables: {files:?}",
            package.display(),
            executables.len()
        ));
    };
    let mut parts = of(&package.join(executable))?;
    let names = files
        .iter()
        .map(|file| Part::new(format!("{FILE}{file}"), &[]));
    parts.extend(names);
    Ok(parts)
}

/// The files under `dir`, each by its path there with `/` between names.
fn files_under(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            files_under(&entry.path(), &format!("{name}/"), out)?;
        } else {
            out.push(name);
        }
    }
    Ok(())
}

fn of_bytes(bytes: &[u8]) -> Result<Vec<Part>, object::Error> {
    let file = object::File::parse(bytes)?;
    let mut sections: Vec<(usize, usize, String)> = file
        .sections()
        .filter_map(|section| {
            let (start, size) = section.file_range()?;
            let name = section.name().unwrap_or("a section without a name");
            let start = usize::try_from(start).ok()?;
            Some((start, usize::try_from(size).ok()?, name.to_owned()))
        })
        .collect();
    sections.sort();
    let segments: Vec<(usize, String)> = file
        .segments()
        .filter_map(|segment| {
            let start = usize::try_from(segment.file_range().0).ok()?;
            Some((start, segment.name().ok().flatten()?.to_owned()))
        })
        .collect();
    // The bytes between two sections: headers, padding, and what only a
    // segment has, such as the symbols and the signature of a Mach-O file,
    // which start at a page of their own.
    let between = |start: usize, end: usize, after: Option<&str>| {
        let segment = segments
            .iter()
            .find(|(from, _)| (start..end).contains(from));
        match (after, segment) {
            (None, _) => HEADERS.to_owned(),
            (Some(_), Some((_, segment))) => format!("the segment {segment}"),
            (Some(section), None) => format!("what follows {section}"),
        }
    };
    let mut parts = vec![Part::new(WHOLE, bytes)];
    let mut at = 0;
    let mut after = None;
    for (start, size, name) in &sections {
        if *start > at {
            let gap = bytes.get(at..*start).unwrap_or_default();
            parts.push(Part::new(between(at, *start, after), gap));
        }
        let from = at.max(*start);
        let end = start.saturating_add(*size).min(bytes.len());
        if let Some(contents) = bytes.get(from..end) {
            parts.push(Part::new(name, contents));
            at = end;
        }
        after = Some(name.as_str());
    }
    if at < bytes.len() {
        let rest = bytes.get(at..).unwrap_or_default();
        parts.push(Part::new(between(at, bytes.len(), after), rest));
    }
    Ok(parts)
}

/// The text of `parts`: a line of the hash, the size and the name for each.
#[must_use]
pub fn write(parts: &[Part]) -> String {
    let mut out = String::new();
    for part in parts {
        let _ = writeln!(out, "{} {} {}", part.hash, part.size, part.name);
    }
    out
}

/// The parts that [`write()`] wrote as `text`.
///
/// # Errors
///
/// Names a line that is none of it, and says so when the first part is not
/// the whole file.
pub fn read(text: &str) -> Result<Vec<Part>, String> {
    let parts = text
        .lines()
        .map(|line| {
            let mut words = line.splitn(3, ' ');
            let (hash, size, name) = (words.next(), words.next(), words.next());
            hash.zip(size.and_then(|size| size.parse().ok()))
                .zip(name)
                .map(|((hash, size), name)| Part {
                    name: name.to_owned(),
                    size,
                    hash: hash.to_owned(),
                })
                .ok_or_else(|| format!("`{line}` is no part of an executable"))
        })
        .collect::<Result<Vec<Part>, String>>()?;
    if parts.first().is_some_and(|part| part.name == WHOLE) {
        Ok(parts)
    } else {
        Err("the parts of an executable do not begin with the whole file".to_owned())
    }
}

/// How many checksums make the whole difference between `windows`, the parts of
/// an executable that a Windows host built with the `lld` of its Rust
/// toolchain, and `other`, those of the same executable from another host
/// (D-3272). `None` when anything else differs, and when nothing does.
///
/// A PDB has a checksum of the bytes of each input section. For a section
/// without bytes, `lld` asks for the checksum of nothing at the address 0.
/// zlib answers with its initial value, which `lld` turns into `0xffffffff`,
/// and LLVM's own code answers 0. Rust builds its `lld` with zlib for every
/// host but Windows. The PDB's hash, its id, then differs too, the executable
/// holds that id, and its time stamps are a hash of it.
///
/// So this asks that the PDBs and the executables are the same bytes once
/// these checksums and these hashes are 0, and that the Windows host wrote no
/// `0xffffffff`, and that both wrote files of the same names (D-3275). It can go when Rust builds its `lld` with one setting for
/// every host: `LLVM_ENABLE_ZLIB` in `src/bootstrap/src/core/build_steps/llvm.rs`.
#[must_use]
pub fn excused(windows: &[Part], other: &[Part]) -> Option<usize> {
    let ones = |parts: &[Part]| {
        let count = parts.iter().find_map(|part| part.name.strip_prefix(ONES))?;
        count.parse::<usize>().ok()
    };
    let same = |name: &str| {
        let of = |parts: &[Part]| parts.iter().find(|part| part.name == name).cloned();
        of(windows).is_some_and(|part| of(other) == Some(part))
    };
    let files = |parts: &[Part]| -> Vec<Part> {
        let named = parts.iter().filter(|part| part.name.starts_with(FILE));
        named.cloned().collect()
    };
    let count = ones(other).filter(|count| *count > 0)?;
    (ones(windows) == Some(0)
        && same(NEUTRAL_PDB)
        && same(NEUTRAL)
        && files(windows) == files(other))
    .then_some(count)
}

/// The parts that hold a hash of the others or their places, so they differ
/// whenever another part does: the build ID of an executable for Linux, the
/// headers, which hold the UUID for macOS and the time stamp for Windows, and
/// `.rdata`, which holds the hash of the PDB.
const FOLLOWING: [&str; 7] = [
    ".rdata",
    pdb::PDB_HEADER,
    pdb::PDB,
    NEUTRAL_PDB,
    NEUTRAL,
    ".note.gnu.build-id",
    HEADERS,
];

/// The name of the bytes before the first section.
const HEADERS: &str = "the headers";

/// Where `a` and `b`, the parts of two executables, differ: the first of
/// [`differences()`] and the next ones. `None` when the executables are the
/// same bytes.
#[must_use]
pub fn difference(a: &[Part], b: &[Part]) -> Option<String> {
    let mut said = differences(a, b).into_iter();
    let first = said.next()?;
    let next: Vec<String> = said.by_ref().take(3).collect();
    let more = match said.count() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    if next.is_empty() {
        return Some(first);
    }
    Some(format!("{first}, then {}{more}", next.join(", ")))
}

/// Each part of two executables that differs, with its sizes. The parts that
/// only follow another's difference come last. Empty when the executables are
/// the same bytes.
#[must_use]
pub fn differences(a: &[Part], b: &[Part]) -> Vec<String> {
    if a == b {
        return Vec::new();
    }
    // The whole file differs whenever a part does.
    let (a, b) = (
        a.get(1..).unwrap_or_default(),
        b.get(1..).unwrap_or_default(),
    );
    // Where both have as many parts, a part with another name is the same one.
    let paired = a.len() == b.len();
    let mut differing = Vec::new();
    for at in 0..a.len().max(b.len()) {
        match (a.get(at), b.get(at)) {
            (Some(x), Some(y)) if x == y => {}
            (Some(x), Some(y)) if x.name == y.name => {
                let sizes = if x.size == y.size {
                    format!("{} ({} bytes in both)", x.name, x.size)
                } else {
                    format!("{} ({} and {} bytes)", x.name, x.size, y.size)
                };
                differing.push((x.name.as_str(), sizes));
            }
            (x, y) => {
                let name = |part: Option<&Part>| {
                    part.map_or_else(
                        || "the end of the file".to_owned(),
                        |part| part.name.clone(),
                    )
                };
                let names = format!("{} in one is {} in the other", name(x), name(y));
                differing.push(("", names));
                if !paired {
                    break;
                }
            }
        }
    }
    differing.sort_by_key(|(name, _)| FOLLOWING.contains(name));
    if differing.is_empty() {
        return vec![WHOLE.to_owned()];
    }
    differing.into_iter().map(|(_, said)| said).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of this test's executable hold every byte of it once, and a
    /// changed byte is found in its section.
    // @decisions: D-3246
    #[test]
    fn cross_parts_of_an_executable() {
        let bytes = fs::read(std::env::current_exe().unwrap()).unwrap();
        let parts = of_bytes(&bytes).unwrap();
        assert_eq!(parts[0].size, bytes.len());
        let sum: usize = parts.iter().skip(1).map(|part| part.size).sum();
        assert_eq!(sum, bytes.len());
        assert_eq!(read(&write(&parts)).unwrap(), parts);
        assert_eq!(difference(&parts, &parts), None);

        let file = object::File::parse(&*bytes).unwrap();
        let text = file
            .sections()
            .find(|section| matches!(section.name(), Ok(".text" | "__text")))
            .unwrap();
        let (start, _) = text.file_range().unwrap();
        let mut changed = bytes.clone();
        changed[usize::try_from(start).unwrap()] ^= 1;
        let said = difference(&parts, &of_bytes(&changed).unwrap()).unwrap();
        assert!(said.contains("text (") && said.ends_with(" bytes in both)"));
    }

    /// The files beside an executable are parts of it.
    // @decisions: D-3246
    #[test]
    fn cross_parts_beside_the_executable() {
        let scratch = crate::cache::FreshDir::create("cheby-parts").unwrap();
        let program = scratch.path().join("app");
        fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let alone = of(&program).unwrap();
        let dwarf = scratch.path().join("app.dSYM/Contents/Resources");
        fs::create_dir_all(&dwarf).unwrap();
        fs::write(dwarf.join("app"), "dwarf").unwrap();
        let all = of(&program).unwrap();
        let (executable, beside) = all.split_at(alone.len());
        assert_eq!(executable, alone);
        let names: Vec<&str> = beside.iter().map(|part| part.name.as_str()).collect();
        assert_eq!(names, [".dSYM/Contents/Resources/app"]);
        // `cheby_link`'s tests take a PDB apart, which they link.
        fs::write(scratch.path().join("app.pdb"), "pdb").unwrap();
        assert!(of(&program).unwrap_err().contains("it is no PDB"));
        // The PDB of `app.exe` has the same name (D-3163).
        let windows = scratch.path().join("app.exe");
        fs::copy(&program, &windows).unwrap();
        assert!(of(&windows).unwrap_err().contains("it is no PDB"));
    }

    // @decisions: D-3246
    #[test]
    fn cross_parts_that_differ() {
        let parts = |parts: &[(&str, &str)]| {
            let whole: String = parts.iter().map(|(_, bytes)| *bytes).collect();
            let mut out = vec![Part::new(WHOLE, whole.as_bytes())];
            out.extend(
                parts
                    .iter()
                    .map(|(name, bytes)| Part::new(*name, bytes.as_bytes())),
            );
            out
        };
        let one = parts(&[(".text", "code"), (".data", "words")]);
        for (other, expected) in [
            (
                parts(&[(".text", "cope"), (".data", "swords")]),
                ".text (4 bytes in both), then .data (5 and 6 bytes)",
            ),
            (
                parts(&[(".text", "code"), (".data", "swords")]),
                ".data (5 and 6 bytes)",
            ),
            (
                parts(&[(".text", "code"), (".bss", "")]),
                ".data in one is .bss in the other",
            ),
            (
                parts(&[(".text", "code")]),
                ".data in one is the end of the file in the other",
            ),
        ] {
            assert_eq!(difference(&one, &other).as_deref(), Some(expected));
        }
        // A build ID is a hash of the rest, so it says the least.
        let linked = |id, text, comment| {
            parts(&[
                ("the headers", id),
                (".note.gnu.build-id", id),
                (".text", text),
                (".comment", comment),
            ])
        };
        let one = linked("1", "code", "lld");
        assert_eq!(
            difference(&one, &linked("2", "code", "rust-lld")).as_deref(),
            Some(
                ".comment (3 and 8 bytes), then the headers (1 bytes in both), \
                 .note.gnu.build-id (1 bytes in both)"
            )
        );
        assert_eq!(
            difference(&one, &linked("2", "code", "lld")).as_deref(),
            Some("the headers (1 bytes in both), then .note.gnu.build-id (1 bytes in both)")
        );
        for text in ["", "0 1", "00 4 .text\n"] {
            assert!(read(text).is_err(), "{text:?}");
        }
    }
}
