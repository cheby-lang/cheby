//! `cheby.proofs` (D-2537, D-2880): one line per proved check, such as
//!
//! ```text
//! geometry::shape::area requires #1 1f0c…
//! ```
//!
//! the function's path, the word of the check, its number among the
//! function's checks of that word, and the hash of what its proof rests on.
//! The lines are sorted by path, word and number, so an edit changes the
//! lines of the functions it touches and no other.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// The name of the proof file, in the package's root.
pub const PROOFS_FILE: &str = "cheby.proofs";

/// The words of a line's place (D-2537).
const WORDS: [&str; 13] = [
    "assert",
    "decreases",
    "division",
    "ensures",
    "equality",
    "invariant",
    "let-assert",
    "overflow",
    "panic",
    "requires",
    "shift",
    "value",
    "wrapper",
];

/// The place of a proved check.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// The module's path, with the package's own name first.
    pub module: String,
    /// The function, or the check of a type or an alias, such as
    /// `Limit$invariant`.
    pub item: String,
    /// What the check is, such as `requires`.
    pub word: String,
    /// Its number among the function's checks of that word, from 1.
    pub number: u32,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}::{} {} #{}",
            self.module, self.item, self.word, self.number
        )
    }
}

/// The lines of a proof file: the hash of each place.
pub type Lines = BTreeMap<Place, String>;

/// A proof file as it was read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProofFile {
    pub lines: Lines,
    /// The line, from 0, of each place, and of each line that is none: one
    /// that is malformed or names a place again, such as the marks of a
    /// merge conflict.
    pub at: BTreeMap<Place, usize>,
    pub malformed: Vec<usize>,
}

/// The proof file with the text `text`.
#[must_use]
pub fn parse(text: &str) -> ProofFile {
    let mut file = ProofFile::default();
    for (at, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        match parse_line(line) {
            Some((place, hash)) if !file.lines.contains_key(&place) => {
                file.at.insert(place.clone(), at);
                file.lines.insert(place, hash);
            }
            _ => file.malformed.push(at),
        }
    }
    file
}

fn parse_line(line: &str) -> Option<(Place, String)> {
    let mut fields = line.split(' ');
    let (path, word, number, hash) = (
        fields.next()?,
        fields.next()?,
        fields.next()?.strip_prefix('#')?,
        fields.next()?,
    );
    let (module, item) = path.rsplit_once("::")?;
    let hex = hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let digits = !number.starts_with('0') && number.bytes().all(|b| b.is_ascii_digit());
    if fields.next().is_some() || !hex || !digits || !WORDS.contains(&word) {
        return None;
    }
    Some((
        Place {
            module: module.to_owned(),
            item: item.to_owned(),
            word: word.to_owned(),
            number: number.parse().ok()?,
        },
        hash.to_owned(),
    ))
}

/// The text of a proof file with `lines`.
#[must_use]
pub fn format(lines: &Lines) -> String {
    let mut out = String::new();
    for (place, hash) in lines {
        let _ = writeln!(out, "{place} {hash}");
    }
    out
}

/// The text of `root`'s proof file, `None` when it has none.
///
/// # Errors
///
/// A file that cannot be read or is not UTF-8.
pub fn read(root: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(root.join(PROOFS_FILE)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file is read back as it was written, in the order of its places,
    /// numbers as numbers (D-2537, D-2880).
    #[test]
    fn a_file_reads_back() {
        let place = |item: &str, word: &str, number| Place {
            module: "app::geo".to_owned(),
            item: item.to_owned(),
            word: word.to_owned(),
            number,
        };
        let lines: Lines = [
            (place("area", "requires", 10), "b".repeat(64)),
            (place("area", "requires", 2), "a".repeat(64)),
            (place("Limit$invariant", "requires", 1), "c".repeat(64)),
            (place("area", "ensures", 1), "d".repeat(64)),
        ]
        .into_iter()
        .collect();
        let text = format(&lines);
        let places: Vec<&str> = text
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .map(|(place, _)| place)
            .collect();
        assert_eq!(
            places,
            [
                "app::geo::Limit$invariant requires #1",
                "app::geo::area ensures #1",
                "app::geo::area requires #2",
                "app::geo::area requires #10",
            ]
        );
        let file = parse(&text);
        assert_eq!(file.lines, lines);
        assert_eq!(file.malformed, Vec::<usize>::new());
        assert_eq!(parse(&text.replace('\n', "\r\n")).lines, lines);
    }

    /// A line that is not one, or that names a place again, holds nothing.
    #[test]
    fn a_malformed_line_holds_nothing() {
        let hash = "a".repeat(64);
        let text = format!(
            "app::f requires #1 {hash}\n<<<<<<< ours\napp::f requires #1 {hash}\n\
             app::f requires #01 {hash}\napp::f knows #1 {hash}\nf requires #1 {hash}\n\
             app::f requires #2 abc\napp::f requires #3 {hash} x\n"
        );
        let file = parse(&text);
        assert_eq!(file.lines.len(), 1);
        assert_eq!(file.malformed, [1, 2, 3, 4, 5, 6, 7]);
    }
}
