//! The failure file `cheby.failures` (§13.6.1, D-1828, D-1975,
//! ADR-0084): its parser, its writer, the merge of a run's changes into
//! the file on disk, and the judgement of the entries a run selected
//! (D-1829, D-1973, D-1974, D-1989, D-1992, D-1994, D-1995).
//!
//! - [`parse`] reads the text: comments, blank lines ignored, CRLF line
//!   ends, then entries of a header line, a `replay:` line and any number
//!   of `draw:` lines. Two entries with the same header and token merge
//!   (D-1975). [`read`] reads the file of a package root.
//! - [`render`] writes the file's one form: the leading comments, or the
//!   comment line of §13.6.1 when the file has none, then each entry after
//!   a blank line, sorted (D-1975), with LF line ends.
//! - [`judge_entries`] turns the verdicts and the recorded cases of a
//!   run's tests into [`Changes`] and the list of stale entries. It reads
//!   nothing and writes nothing. The host compares the drawn text, which
//!   std renders only in strict runs (D-1974, D-1986).
//! - [`merge`] applies [`Changes`] to a file, and [`write()`] reads the
//!   file again, merges, and replaces it through a temporary file in the
//!   same directory, unless nothing changed (D-1828, D-1975).
//!
//! The session record of a test (D-1830) is the runtime's; the driver
//! hands what it gave back, the runtime's [`SessionResults`], to
//! [`judge_entries`], which stays a pure function that its tests drive
//! with plain data.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use cheby_runtime::generic::string_debug_text;
pub(crate) use cheby_runtime::property::{Recorded, RecordedTarget, SessionResults, Verdict};

/// The file's name, next to `cheby.toml` (D-1828).
pub(crate) const FILE_NAME: &str = "cheby.failures";

/// The comment line the writer puts first in a file that has no leading
/// comments (§13.6.1, D-1975).
pub(crate) const COMMENT_LINE: &str =
    "# Failing cases of property tests. cheby test runs them first.";

/// The target an entry belongs to when it holds a choice of its case's
/// world (D-1835). An entry without one is valid on every target. The
/// order of the variants is the file's order after "none" (D-1975).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum EntryTarget {
    Js,
    Native,
}

impl From<RecordedTarget> for EntryTarget {
    /// The target of a recorded case's token, which its entry's header
    /// names (D-2047).
    fn from(target: RecordedTarget) -> Self {
        match target {
            RecordedTarget::Js => Self::Js,
            RecordedTarget::Native => Self::Native,
        }
    }
}

impl EntryTarget {
    /// The word of the header.
    const fn word(self) -> &'static str {
        match self {
            Self::Js => "js",
            Self::Native => "native",
        }
    }
}

/// The header of an entry: `[<module path> <test name as debug text>
/// <property number>]`, with ` native` or ` js` before the bracket
/// closes when the entry names a target (D-1828).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Header {
    /// The module path, such as `my_app::cart`.
    pub(crate) module: String,
    /// The test's name, decoded from its debug text.
    pub(crate) name: String,
    /// The property's number, from 1 (D-1964).
    pub(crate) number: i64,
    pub(crate) target: Option<EntryTarget>,
}

impl Header {
    /// The header line, brackets included, as the file and the stale note
    /// `note: stale entry in cheby.failures: <header> replay: <token>` show
    /// it (D-1829, D-2004).
    pub(crate) fn render(&self) -> String {
        let mut out = String::from("[");
        out.push_str(&self.module);
        out.push(' ');
        out.push_str(&string_debug_text(&self.name));
        out.push(' ');
        out.push_str(&self.number.to_string());
        if let Some(target) = self.target {
            out.push(' ');
            out.push_str(target.word());
        }
        out.push(']');
        out
    }
}

/// What identifies an entry: its header and its token. Two entries with
/// the same key are one entry (D-1975).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct EntryKey {
    pub(crate) header: Header,
    pub(crate) token: String,
}

/// One entry of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) header: Header,
    /// The text of the `replay:` line, the case's token (D-1827).
    pub(crate) token: String,
    /// The texts of the `draw:` lines, in order; empty for an entry
    /// written by hand from a token (D-1829).
    pub(crate) draws: Vec<String>,
    /// The comment lines directly above the header, `#` included, which
    /// move with the entry (D-1975).
    pub(crate) comments: Vec<String>,
}

impl Entry {
    /// An entry with no comments.
    pub(crate) const fn new(header: Header, token: String, draws: Vec<String>) -> Self {
        Self {
            header,
            token,
            draws,
            comments: Vec::new(),
        }
    }

    pub(crate) fn key(&self) -> EntryKey {
        EntryKey {
            header: self.header.clone(),
            token: self.token.clone(),
        }
    }

    /// The key the file is sorted by (D-1975): module path and the name's
    /// debug text as UTF-8 bytes, the number as a number, the target in
    /// the order none, `js`, `native`, then the token.
    fn order(&self) -> (String, String, i64, Option<EntryTarget>, String) {
        (
            self.header.module.clone(),
            string_debug_text(&self.header.name),
            self.header.number,
            self.header.target,
            self.token.clone(),
        )
    }

    /// Takes in `other`, an entry with the same key: its `draw:` lines
    /// when it has any, and its comments that this entry lacks.
    fn absorb(&mut self, other: Self) {
        if !other.draws.is_empty() {
            self.draws = other.draws;
        }
        for comment in other.comments {
            if !self.comments.contains(&comment) {
                self.comments.push(comment);
            }
        }
    }
}

/// A parsed `cheby.failures`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FailureFile {
    /// The comment block at the start of the file, `#` included, an empty
    /// string standing for a blank line between two of its paragraphs.
    /// Empty when the file starts with an entry; the writer then writes
    /// [`COMMENT_LINE`] (D-1975).
    pub(crate) leading: Vec<String>,
    /// The entries in the file's order, one per key (D-1975). A session's
    /// entry indices point into this list (D-1830).
    pub(crate) entries: Vec<Entry>,
}

/// A file that does not parse: the tool error
/// `cheby.failures:<line>: <message>` (D-1975).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParseError {
    /// The line, from 1.
    pub(crate) line: usize,
    pub(crate) message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{FILE_NAME}:{}: {}", self.line, self.message)
    }
}

/// Why [`read`] gave no file.
#[derive(Debug)]
pub(crate) enum ReadError {
    /// The file exists and cannot be read.
    Io(io::Error),
    /// The file does not parse.
    Parse(ParseError),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Parse(error) => error.fmt(f),
        }
    }
}

/// Reads and parses `<root>/cheby.failures`: `None` when there is no
/// such file.
///
/// # Errors
///
/// [`ReadError::Io`] when the file cannot be read, and
/// [`ReadError::Parse`] when it does not parse, a byte that is not UTF-8
/// included.
pub(crate) fn read(root: &Path) -> Result<Option<FailureFile>, ReadError> {
    let bytes = match fs::read(root.join(FILE_NAME)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::Io(error)),
    };
    let text = String::from_utf8(bytes).map_err(|error| {
        let valid = error.as_bytes().get(..error.utf8_error().valid_up_to());
        let breaks = valid.unwrap_or_default().iter().filter(|&&b| b == b'\n');
        ReadError::Parse(ParseError {
            line: breaks.count().saturating_add(1),
            message: "the line is not UTF-8 text".to_owned(),
        })
    })?;
    parse(&text).map(Some).map_err(ReadError::Parse)
}

/// An entry while its lines are read.
#[derive(Debug)]
struct Open {
    entry: Entry,
    /// The line of its header.
    line: usize,
    replay: bool,
}

/// Parses the text of a failure file (D-1828, D-1975). It reads the form
/// that [`render`] writes, with three allowances: CRLF line ends, blank
/// lines anywhere, and spaces or tabs at the end of a line, which are
/// dropped.
///
/// # Errors
///
/// The first line that does not parse: a header that is not one, a
/// property number of 0, a target word other than `native` and `js`, a
/// `draw:` line before the `replay:` line, a second `replay:` line, an
/// entry without a `replay:` line, a line outside an entry, an indented
/// line, or a byte order mark at the start of the file.
pub(crate) fn parse(text: &str) -> Result<FailureFile, ParseError> {
    if text.starts_with('\u{feff}') {
        return Err(ParseError {
            line: 1,
            message: "the file starts with a byte order mark".to_owned(),
        });
    }
    let mut leading: Vec<Vec<String>> = Vec::new();
    let mut run: Vec<String> = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut open: Option<Open> = None;
    let mut seen_header = false;
    for (index, raw) in text.split('\n').enumerate() {
        let line = index.saturating_add(1);
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let content = raw.trim_end_matches([' ', '\t']);
        let error = |message: &str| ParseError {
            line,
            message: message.to_owned(),
        };
        if content.is_empty() {
            if !seen_header && !run.is_empty() {
                leading.push(std::mem::take(&mut run));
            }
            run.clear();
        } else if content.starts_with([' ', '\t']) {
            return Err(error("the line starts with a space or a tab"));
        } else if content.starts_with('#') {
            run.push(content.to_owned());
        } else if content.starts_with('[') {
            entries.extend(close(open.take())?);
            let header = parse_header(content).map_err(|message| error(&message))?;
            let comments = if seen_header || !leading.is_empty() {
                std::mem::take(&mut run)
            } else {
                // A comment run that starts the file is its leading block,
                // even directly above the first header.
                leading.push(std::mem::take(&mut run));
                Vec::new()
            };
            seen_header = true;
            open = Some(Open {
                entry: Entry {
                    header,
                    token: String::new(),
                    draws: Vec::new(),
                    comments,
                },
                line,
                replay: false,
            });
        } else if let Some(token) = content.strip_prefix("replay:") {
            let Some(entry) = open.as_mut() else {
                return Err(error("a `replay:` line outside an entry"));
            };
            if entry.replay {
                return Err(error("a second `replay:` line in one entry"));
            }
            let Some(token) = field(token) else {
                return Err(error("expected `replay: <token>`"));
            };
            entry.replay = true;
            token.clone_into(&mut entry.entry.token);
            run.clear();
        } else if let Some(draw) = content.strip_prefix("draw:") {
            let Some(entry) = open.as_mut() else {
                return Err(error("a `draw:` line outside an entry"));
            };
            if !entry.replay {
                return Err(error("a `draw:` line before the `replay:` line"));
            }
            let Some(draw) = field(draw) else {
                return Err(error("expected `draw: <debug text>`"));
            };
            entry.entry.draws.push(draw.to_owned());
            run.clear();
        } else if open.is_some() {
            return Err(error("expected a `replay:` or `draw:` line"));
        } else {
            return Err(error("a line outside an entry"));
        }
    }
    entries.extend(close(open)?);
    if !seen_header && !run.is_empty() {
        leading.push(run);
    }
    Ok(FailureFile {
        leading: join_paragraphs(leading),
        entries: dedupe(entries),
    })
}

/// The text after `replay:` or `draw:`: one space, then a text that is
/// not empty and does not start with whitespace.
fn field(rest: &str) -> Option<&str> {
    rest.strip_prefix(' ')
        .filter(|text| !text.is_empty() && !text.starts_with(char::is_whitespace))
}

/// The entry whose lines ended, when it has its `replay:` line.
fn close(open: Option<Open>) -> Result<Option<Entry>, ParseError> {
    match open {
        None => Ok(None),
        Some(open) if open.replay => Ok(Some(open.entry)),
        Some(open) => Err(ParseError {
            line: open.line,
            message: "the entry has no `replay:` line".to_owned(),
        }),
    }
}

/// The paragraphs of the leading block as lines, one empty line between
/// two paragraphs.
fn join_paragraphs(paragraphs: Vec<Vec<String>>) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in paragraphs.into_iter().filter(|p| !p.is_empty()) {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(paragraph);
    }
    lines
}

/// The message of a header that has not the header's shape.
const MALFORMED_HEADER: &str =
    "expected a header `[<module path> \"<test name>\" <property number>]`";

/// Parses a header line `[<module path> <name> <number>( native| js)?]`.
fn parse_header(line: &str) -> Result<Header, String> {
    let malformed = || MALFORMED_HEADER.to_owned();
    let inner = line
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(malformed)?;
    let (module, rest) = inner.split_once(' ').ok_or_else(malformed)?;
    if module.is_empty() {
        return Err(malformed());
    }
    if !is_module_path(module) {
        return Err(format!("`{module}` is not a module path"));
    }
    let (name, after) = decode_debug_string(rest)?;
    let written = rest.get(..rest.len().saturating_sub(after.len()));
    if written != Some(string_debug_text(&name).as_str()) {
        // Debug text has one form: no raw control character, and no
        // escape where a plain character is written (§3.13).
        return Err(NOT_DEBUG_TEXT.to_owned());
    }
    let rest = after.strip_prefix(' ').ok_or_else(malformed)?;
    let (number, target) = match rest.split_once(' ') {
        Some((number, target)) => (number, Some(target)),
        None => (rest, None),
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "the property number `{number}` is not a whole number"
        ));
    }
    if number.len() > 1 && number.starts_with('0') {
        return Err(format!("the property number `{number}` starts with 0"));
    }
    let number: i64 = number
        .parse()
        .map_err(|_| format!("the property number `{number}` is too large"))?;
    if number == 0 {
        return Err("property number 0: properties are numbered from 1".to_owned());
    }
    let target = match target {
        None => None,
        Some("js") => Some(EntryTarget::Js),
        Some("native") => Some(EntryTarget::Native),
        Some(word) => {
            return Err(format!(
                "unknown target `{word}`: expected `native` or `js`"
            ));
        }
    };
    Ok(Header {
        module: module.to_owned(),
        name,
        number,
        target,
    })
}

/// Whether `path` is a module path: `LOWER` identifiers joined by `::`
/// (§2.3, §7.2).
fn is_module_path(path: &str) -> bool {
    path.split("::").all(|segment| {
        let mut bytes = segment.bytes();
        segment != "_"
            && bytes
                .next()
                .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
            && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// The message of a test name that is not a string's debug text.
const NOT_DEBUG_TEXT: &str = "the test name is not a string's debug text";

/// Decodes the debug text of a `String` at the start of `text` (§3.13,
/// D-531, D-557): the text it stands for and what follows its closing
/// quote. Reads every escape that debug text writes, so a name with `"`,
/// `]` or a line break reads back.
fn decode_debug_string(text: &str) -> Result<(String, &str), String> {
    let not_debug_text = || NOT_DEBUG_TEXT.to_owned();
    let mut chars = text.chars();
    if chars.next() != Some('"') {
        return Err(not_debug_text());
    }
    let mut out = String::new();
    loop {
        match chars.next() {
            None => return Err(not_debug_text()),
            Some('"') => return Ok((out, chars.as_str())),
            Some('\\') => {
                let decoded = match chars.next() {
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('{') => '{',
                    Some('u') => decode_unicode_escape(&mut chars).ok_or_else(not_debug_text)?,
                    Some(_) | None => return Err(not_debug_text()),
                };
                out.push(decoded);
            }
            Some(c) => out.push(c),
        }
    }
}

/// The code point of the `{…}` of a `\u{…}` escape: one to six hex
/// digits.
fn decode_unicode_escape(chars: &mut std::str::Chars<'_>) -> Option<char> {
    if chars.next() != Some('{') {
        return None;
    }
    let mut value: u32 = 0;
    let mut digits: u8 = 0;
    loop {
        let c = chars.next()?;
        if c == '}' {
            break;
        }
        let digit = c.to_digit(16)?;
        digits = digits.checked_add(1)?;
        if digits > 6 {
            return None;
        }
        value = value.checked_mul(16)?.checked_add(digit)?;
    }
    if digits == 0 {
        return None;
    }
    char::from_u32(value)
}

/// The entries with one entry per key, in the order of each key's first
/// entry; a later entry with the same key gives its `draw:` lines and its
/// comments to the first (D-1975).
fn dedupe(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
    let mut at: HashMap<EntryKey, usize> = HashMap::new();
    for entry in entries {
        let key = entry.key();
        if let Some(first) = at.get(&key).and_then(|&index| out.get_mut(index)) {
            first.absorb(entry);
        } else {
            at.insert(key, out.len());
            out.push(entry);
        }
    }
    out
}

/// The file's one form (D-1975): the leading comments, or [`COMMENT_LINE`]
/// when there are none (D-2021), then each entry after a blank line, its comments
/// first, sorted by module path, test name, the path and the name's debug
/// text compared as UTF-8 bytes, then property number as a number, target
/// (none, `js`, `native`) and token. LF line ends.
pub(crate) fn render(file: &FailureFile) -> String {
    let mut out = String::new();
    if file.leading.is_empty() {
        out.push_str(COMMENT_LINE);
        out.push('\n');
    }
    for line in &file.leading {
        out.push_str(line);
        out.push('\n');
    }
    let mut entries: Vec<&Entry> = file.entries.iter().collect();
    entries.sort_by_cached_key(|entry| entry.order());
    for entry in entries {
        out.push('\n');
        for comment in &entry.comments {
            out.push_str(comment);
            out.push('\n');
        }
        out.push_str(&entry.header.render());
        out.push('\n');
        out.push_str("replay: ");
        out.push_str(&entry.token);
        out.push('\n');
        for draw in &entry.draws {
            out.push_str("draw: ");
            out.push_str(draw);
            out.push('\n');
        }
    }
    out
}

/// What a run changes in the file, by entry key, so the changes apply to
/// the file as it is on disk when the run ends (D-1828).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    /// `draw:` lines for an entry that has none (D-1829).
    pub(crate) fills: Vec<(EntryKey, Vec<String>)>,
    /// An entry whose case shrank further, and the entry that replaces it
    /// and takes its comments (D-1973, D-1974).
    pub(crate) replacements: Vec<(EntryKey, Entry)>,
    /// New entries of failed tests (D-1973).
    pub(crate) additions: Vec<Entry>,
    /// Stale entries that `--prune-failures` removes (D-1829).
    pub(crate) removals: Vec<EntryKey>,
}

impl Changes {
    /// Whether the run changes nothing, so the file is not written
    /// (D-1975).
    pub(crate) const fn is_empty(&self) -> bool {
        self.fills.is_empty()
            && self.replacements.is_empty()
            && self.additions.is_empty()
            && self.removals.is_empty()
    }
}

/// Applies `changes` to `file`: fills, removals, replacements (in the
/// place of the entry they replace, or added when it is gone), then
/// additions, and merges the entries that then share a key (D-1975). A
/// fill or a removal of an entry that is gone does nothing.
pub(crate) fn merge(file: FailureFile, changes: &Changes) -> FailureFile {
    let FailureFile {
        leading,
        mut entries,
    } = file;
    for (key, draws) in &changes.fills {
        for entry in entries.iter_mut().filter(|entry| entry.key() == *key) {
            if entry.draws.is_empty() {
                entry.draws.clone_from(draws);
            }
        }
    }
    entries.retain(|entry| !changes.removals.contains(&entry.key()));
    for (key, replacement) in &changes.replacements {
        let mut replacement = replacement.clone();
        if let Some(old) = entries.iter_mut().find(|entry| entry.key() == *key) {
            let mut comments = std::mem::take(&mut old.comments);
            for comment in replacement.comments {
                if !comments.contains(&comment) {
                    comments.push(comment);
                }
            }
            replacement.comments = comments;
            *old = replacement;
        } else {
            entries.push(replacement);
        }
    }
    entries.extend(changes.additions.iter().cloned());
    FailureFile {
        leading,
        entries: dedupe(entries),
    }
}

/// Why [`write()`] wrote nothing: the `<error>` of
/// `note: cannot write cheby.failures: <error>` (D-1975), whose text the
/// caller writes.
#[derive(Debug)]
pub(crate) enum WriteError {
    /// The file on disk could not be read again, or does not parse.
    Reread(ReadError),
    /// The temporary file could not be written or renamed.
    Write(io::Error),
}

/// Applies `changes` to `<root>/cheby.failures`: reads the file again,
/// merges, writes `cheby.failures.tmp-<pid>` in the same directory and
/// renames it over the file (D-1828, D-1975). Writes nothing when the
/// merge changes nothing, and creates no file that would hold no entry.
/// Returns whether it wrote the file.
///
/// # Errors
///
/// [`WriteError::Reread`] when the re-read fails or does not parse, and
/// [`WriteError::Write`] when the write or the rename fails. The
/// temporary file is removed then.
pub(crate) fn write(root: &Path, changes: &Changes) -> Result<bool, WriteError> {
    write_with(root, changes, |from, to| fs::rename(from, to))
}

/// [`write()`] with the rename given, so a test can make it fail.
pub(crate) fn write_with(
    root: &Path,
    changes: &Changes,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<bool, WriteError> {
    let on_disk = read(root).map_err(WriteError::Reread)?;
    let exists = on_disk.is_some();
    let before = on_disk.unwrap_or_default();
    let merged = merge(before.clone(), changes);
    if merged == before || (!exists && merged.entries.is_empty()) {
        return Ok(false);
    }
    let path = root.join(FILE_NAME);
    let temp = root.join(format!("{FILE_NAME}.tmp-{}", crate::process_id()));
    let written = fs::write(&temp, render(&merged)).and_then(|()| rename(&temp, &path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(WriteError::Write(error));
    }
    Ok(true)
}

/// How the run's selection sorts an entry of the file (§13.6.1, D-1974).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// An entry of the selected test at this index of the run's tests: the
    /// filter and `--module` match its header and the test runs here.
    Selected(usize),
    /// Outside the filter or `--module`, of a test that the target left
    /// out, or of another target (D-1835): not judged.
    Untouched,
    /// Inside the filter and `--module`, and no test of its name exists on
    /// any target: stale (D-1829, D-1974).
    Orphan,
}

/// How a selected test ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunOutcome {
    Passed,
    Failed,
    /// It did not run, so it judges nothing.
    NotRun,
}

/// A selected test, as [`judge_entries`] sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TestRun {
    pub(crate) module: String,
    pub(crate) name: String,
    pub(crate) outcome: RunOutcome,
    /// `None` when the test gave no results, which judges nothing.
    pub(crate) results: Option<SessionResults>,
}

/// The changes a run makes and its stale entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Judgement {
    pub(crate) changes: Changes,
    /// The indices of the stale entries, in the file's order, for the
    /// notes (D-1829).
    pub(crate) stale: Vec<usize>,
}

/// Judges the entries of `file` after a run (D-1829, D-1973, D-1974,
/// D-1989, D-1994, D-1995). `kinds` sorts each entry by index (an index
/// past its end is untouched), and `tests` holds the selected tests that
/// [`EntryKind::Selected`] points to. A session gives one verdict per
/// entry; were there two, the last would count.
///
/// - An orphan is stale. An untouched entry is left alone.
/// - An entry with an `Unfollowable` verdict is stale. One with a
///   `Passed` verdict is stale when it has lines and they differ from
///   those it drew. One with a `Failed` verdict is never stale.
/// - An entry without lines gets those it drew under a `Passed` or a
///   `Failed` verdict (D-1829, D-1973, D-1974), unless a recorded case
///   replaces it or a drawn text would not parse back. A not
///   deterministic failure leaves its entry as it was (D-1995), so the
///   session hands back no drawn text with its `Failed` verdict.
/// - An entry without a verdict is stale when its number is above the
///   count of properties its test started and the test passed, and is
///   left alone otherwise.
/// - The cases recorded by a failed test replace the entry they name or
///   are added; those of a passing test are ignored (D-1973). The header
///   names the target of a case whose run recorded a world choice, so a
///   replacement of an entry without a target word gets the word
///   (D-1835, D-2047).
/// - With `prune` the stale entries are removed.
pub(crate) fn judge_entries(
    file: &FailureFile,
    kinds: &[EntryKind],
    tests: &[TestRun],
    prune: bool,
) -> Judgement {
    let mut judgement = Judgement::default();
    for (index, entry) in file.entries.iter().enumerate() {
        let kind = kinds.get(index).copied().unwrap_or(EntryKind::Untouched);
        let test = match kind {
            EntryKind::Untouched => continue,
            EntryKind::Orphan => {
                judgement.stale.push(index);
                continue;
            }
            EntryKind::Selected(test) => test,
        };
        let Some(test) = tests.get(test) else {
            continue;
        };
        let Some(results) = test.results.as_ref() else {
            continue;
        };
        let passed = match test.outcome {
            RunOutcome::Passed => true,
            RunOutcome::Failed => false,
            RunOutcome::NotRun => continue,
        };
        let verdict = results
            .verdicts
            .iter()
            .rev()
            .find(|(of, _, _)| *of == index);
        match verdict {
            Some((_, Verdict::Unfollowable, _)) => judgement.stale.push(index),
            Some((_, Verdict::Passed | Verdict::Failed, drawn)) if entry.draws.is_empty() => {
                if !drawn.is_empty() && drawn.iter().all(|draw| one_field(draw)) {
                    judgement.changes.fills.push((entry.key(), drawn.clone()));
                }
            }
            Some((_, Verdict::Passed, drawn)) => {
                if entry.draws != *drawn {
                    judgement.stale.push(index);
                }
            }
            Some((_, Verdict::Failed, _)) => {}
            None => {
                if passed && entry.header.number > results.started {
                    judgement.stale.push(index);
                }
            }
        }
    }
    for (at, test) in tests.iter().enumerate() {
        let Some(results) = test.results.as_ref() else {
            continue;
        };
        if test.outcome != RunOutcome::Failed {
            continue;
        }
        for recorded in &results.recorded {
            if !writable(recorded) {
                continue;
            }
            let header = Header {
                module: test.module.clone(),
                name: test.name.clone(),
                number: recorded.property,
                target: recorded.target.map(EntryTarget::from),
            };
            let entry = Entry::new(header, recorded.token.clone(), recorded.draws.clone());
            let replaced = recorded.replaces.and_then(|index| {
                let owned = kinds.get(index) == Some(&EntryKind::Selected(at));
                file.entries.get(index).filter(|_| owned)
            });
            match replaced {
                Some(old) => judgement.changes.replacements.push((old.key(), entry)),
                None => judgement.changes.additions.push(entry),
            }
        }
    }
    let replaced: Vec<EntryKey> = judgement
        .changes
        .replacements
        .iter()
        .map(|(key, _)| key.clone())
        .collect();
    judgement
        .changes
        .fills
        .retain(|(key, _)| !replaced.contains(key));
    if prune {
        judgement.changes.removals = judgement
            .stale
            .iter()
            .filter_map(|&index| file.entries.get(index))
            .map(Entry::key)
            .filter(|key| !replaced.contains(key))
            .collect();
    }
    judgement
}

/// Whether a recorded case can be written as an entry that parses again
/// to the same case: a property number from 1, and a token and draws that
/// are each [`one_field`]. A case that is not is left out; only a bug of
/// the runtime makes one.
fn writable(recorded: &Recorded) -> bool {
    recorded.property >= 1
        && one_field(&recorded.token)
        && recorded.draws.iter().all(|draw| one_field(draw))
}

/// Whether `text` reads back unchanged as the text of a `replay:` or a
/// `draw:` line: not empty, without a line break, and neither starting
/// nor ending with whitespace, which the parser rejects or trims.
fn one_field(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(['\n', '\r'])
        && !text.starts_with(char::is_whitespace)
        && !text.ends_with(char::is_whitespace)
}
