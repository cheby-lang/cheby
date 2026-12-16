//! The text of a bundle, with the source of each copied piece, from which the
//! bundle's source map is made (D-2259).

use std::ops::Range;

use oxc_sourcemap::{OwnedSourceMap, SourceMap, SourceMapBuilder};

use crate::foreign::{Lines, cut};

/// A text that grows at its end.
#[derive(Default, Debug)]
pub(super) struct Writer {
    pub(super) text: String,
    pieces: Vec<Piece>,
}

/// What stands from a byte of the text on, up to the next piece.
#[derive(Debug)]
struct Piece {
    at: usize,
    from: Author,
}

#[derive(Debug)]
enum Author {
    /// The joiner.
    Joiner,
    /// A hand-written file, by its number, from that byte on.
    File(usize, usize),
    /// The generated code, which has a map of its own.
    Program,
}

impl Writer {
    /// Writes text of the joiner.
    pub(super) fn push(&mut self, text: &str) {
        self.piece(Author::Joiner, text);
    }

    /// Copies `range` of the hand-written file `file`, whose text is `text`.
    pub(super) fn copy(&mut self, file: usize, text: &str, range: Range<usize>) {
        self.piece(Author::File(file, range.start), cut(text, range));
    }

    /// Writes the generated code, at the start of a line.
    pub(super) fn program(&mut self, text: &str) {
        self.piece(Author::Program, text);
    }

    /// Leaves one line empty, unless the text is empty.
    pub(super) fn start_block(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            self.push("\n");
        }
    }

    /// Ends the line, if it is not empty.
    pub(super) fn end_line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.push("\n");
        }
    }

    fn piece(&mut self, from: Author, text: &str) {
        if !text.is_empty() {
            let at = self.text.len();
            self.pieces.push(Piece { at, from });
            self.text.push_str(text);
        }
    }

    /// The map from the text to the hand-written files, given by their names
    /// and texts, and to the sources of the generated code.
    pub(super) fn map(
        &self,
        files: &[(&str, &str)],
        program: Option<&SourceMap<'_>>,
    ) -> OwnedSourceMap {
        let mut builder = SourceMapBuilder::default();
        let lines: Vec<Lines> = files.iter().map(|(_, text)| Lines::new(text)).collect();
        for (name, text) in files {
            builder.add_source_and_content(name, text);
        }
        let mut here = Position::default();
        for (i, piece) in self.pieces.iter().enumerate() {
            let end = self
                .pieces
                .get(i.saturating_add(1))
                .map_or(self.text.len(), |next| next.at);
            let text = cut(&self.text, piece.at..end);
            match piece.from {
                Author::Joiner => {
                    builder.add_token(here.line, here.column, 0, 0, None, None);
                    here.advance(text);
                }
                Author::File(file, offset) => {
                    let mut there = Position::default();
                    if let (Some(lines), Some((_, source))) = (lines.get(file), files.get(file)) {
                        let (line, start) = lines.line(offset);
                        there.line = number(line);
                        there.advance(cut(source, start..offset));
                    }
                    copied(&mut builder, number(file), text, &mut here, there);
                }
                Author::Program => {
                    if let Some(map) = program {
                        append(&mut builder, map, here.line);
                    }
                    here.advance(text);
                }
            }
        }
        builder.into_owned_sourcemap()
    }
}

/// Maps `text`, copied from the position `there` of a file to `here`. Each
/// line and each word gets a mapping, since a host reports positions that are
/// the starts of words. A line of a comment gets one.
fn copied(
    builder: &mut SourceMapBuilder<'_>,
    file: u32,
    text: &str,
    here: &mut Position,
    mut there: Position,
) {
    for line in text.split_inclusive('\n') {
        let comment = ["//", "/*", "* "]
            .iter()
            .any(|start| line.trim_start().starts_with(start));
        let mut first = true;
        let mut in_word = false;
        for c in line.chars() {
            let word = c.is_alphanumeric() || c == '_' || c == '$';
            if first || (word && !in_word && !comment) {
                builder.add_token(
                    here.line,
                    here.column,
                    there.line,
                    there.column,
                    Some(file),
                    None,
                );
            }
            first = false;
            in_word = word;
            here.step(c);
            there.step(c);
        }
    }
}

/// Adds the mappings of `map`, whose text starts at the line `line`.
fn append<'a>(builder: &mut SourceMapBuilder<'a>, map: &'a SourceMap<'_>, line: u32) {
    let sources: Vec<u32> = map
        .get_sources()
        .zip(map.get_source_contents())
        .map(|(source, content)| {
            builder.add_source_and_content(source.unwrap_or(""), content.unwrap_or(""))
        })
        .collect();
    let names: Vec<u32> = map.get_names().map(|name| builder.add_name(name)).collect();
    let find = |all: &[u32], id: Option<u32>| {
        id.and_then(|id| all.get(usize::try_from(id).ok()?).copied())
    };
    for token in map.get_tokens() {
        builder.add_token(
            token.get_dst_line().saturating_add(line),
            token.get_dst_col(),
            token.get_src_line(),
            token.get_src_col(),
            find(&sources, token.get_source_id()),
            find(&names, token.get_name_id()),
        );
    }
}

/// A line and a column as source maps count them: from 0, the column in
/// UTF-16 units.
#[derive(Clone, Copy, Default, Debug)]
struct Position {
    line: u32,
    column: u32,
}

impl Position {
    fn step(&mut self, c: char) {
        if c == '\n' {
            self.line = self.line.saturating_add(1);
            self.column = 0;
        } else {
            self.column = self.column.saturating_add(number(c.len_utf16()));
        }
    }

    fn advance(&mut self, text: &str) {
        for c in text.chars() {
            self.step(c);
        }
    }
}

fn number(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
