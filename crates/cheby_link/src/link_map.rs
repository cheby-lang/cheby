//! The map file that a macOS link writes (D-2922): where the linker put
//! each function of each object, which `dsym` reads the addresses of the
//! `.dSYM`'s DWARF from.
//!
//! `ld64.lld` and Apple's linker write the same text for `-map`: a list of
//! the files of the link under `# Object files:`, `[  1] app.o`, and one
//! line per symbol that is in the output under `# Symbols:`, its address,
//! its size, its file's number and its name, separated by tabs:
//!
//! ```text
//! 0x100000400  0x00000030  [  1] _cb$fn$app$main
//! ```
//!
//! What `-dead_strip` dropped stands apart, under `# Dead Stripped
//! Symbols:`. The executable's own symbol table does not serve: objects may
//! define local functions of one name (D-918), and it does not say whose
//! each is.

use std::collections::BTreeMap;

use crate::LinkError;

/// Where the linker put a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Its address in the executable, before the loader slides it.
    pub address: u64,
    /// Its size as the linker sees it, up to the next symbol of its
    /// section, padding included.
    pub size: u64,
}

/// The symbols of a map file, each under the file name of its object, the
/// last component of the path the map gives, and its own name.
pub(crate) type Placements<'a> = BTreeMap<(&'a str, &'a str), Entry>;

/// The part of the map file a line belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Files,
    Symbols,
    Other,
}

/// Reads the symbols of the link's own object files, `<name>.o`, from `map`.
/// The members of archives, `lib.a(member.o)`, and what the linker made
/// itself are left out, and so is a line that is not of the form above.
///
/// # Errors
///
/// [`LinkError::Object`] for a text without a list of symbols, which no
/// linker of a macOS link writes.
pub(crate) fn placements(map: &str) -> Result<Placements<'_>, LinkError> {
    let mut part = Part::Other;
    let mut files: BTreeMap<u64, &str> = BTreeMap::new();
    let mut out = Placements::new();
    let mut listed = false;
    for line in map.lines() {
        match line {
            "# Object files:" => part = Part::Files,
            "# Symbols:" => (part, listed) = (Part::Symbols, true),
            "# Sections:" | "# Dead Stripped Symbols:" => part = Part::Other,
            _ => match part {
                Part::Files => {
                    if let Some((number, path)) = numbered(line)
                        && path.strip_suffix(".o").is_some()
                    {
                        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
                        files.insert(number, name);
                    }
                }
                Part::Symbols => {
                    if let Some((number, name, entry)) = symbol(line)
                        && let Some(&file) = files.get(&number)
                    {
                        out.entry((file, name)).or_insert(entry);
                    }
                }
                Part::Other => {}
            },
        }
    }
    if listed {
        Ok(out)
    } else {
        Err(LinkError::Object(
            "the linker's map file lists no symbols".to_owned(),
        ))
    }
}

/// `[  1] rest` as its number and the rest.
fn numbered(text: &str) -> Option<(u64, &str)> {
    let (number, rest) = text.strip_prefix('[')?.split_once("] ")?;
    Some((number.trim_start().parse().ok()?, rest))
}

/// A line of `# Symbols:` as its file's number, its name and its place.
fn symbol(line: &str) -> Option<(u64, &str, Entry)> {
    let mut parts = line.splitn(3, '\t');
    let address = hex(parts.next()?)?;
    let size = hex(parts.next()?)?;
    let (number, name) = numbered(parts.next()?)?;
    Some((number, name, Entry { address, size }))
}

fn hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
}
