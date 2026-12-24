//! The parser: raw tokens to events (A4-A8, D-272, D-280).
//!
//! A hand-written recursive-descent parser over Appendix A. It reads tokens
//! through [`input::Input`], which applies the newline policy of §2.8
//! (D-231), and emits [`Event`]s that [`crate::tree::build`] turns into the
//! lossless tree. Markers work as in rust-analyzer: [`Parser::start`] opens a
//! node, [`Marker::complete`] closes it with its kind, and
//! [`CompletedMarker::precede`] wraps a finished node in a new one.
//!
//! The parser never fails and never panics. It always produces a tree that
//! covers the whole input, reports grammar errors (class G) as diagnostics
//! with codes, and recovers by skipping into `ERROR` nodes (A8). Every loop
//! consumes a token or exits, and a fuel counter in the input turns a loop
//! that does not into a truncated parse instead of a hang. Nesting is
//! limited to [`MAX_DEPTH`] levels (E0016).
//!
//! Where the spec rejects a shape that `tree-sitter-cheby` accepts, the
//! parser accepts and validation reports (D-424). Line breaks (§2.8),
//! lexical errors (§2.1, §2.5) and reserved keywords (§2.4) are grammar
//! errors in both parsers; `tree-sitter-cheby` rejects them too from the
//! commit pinned in `tests/tree-sitter-cheby.rev`.

mod grammar;
mod habits;

pub use habits::panic_help;
pub(crate) use habits::{CAST_HELP, is_cast_target};
mod input;
mod recovery;

use std::num::NonZeroU32;

use cheby_diag::codes;
use cheby_diag::{Diagnostic, FileId, Span, TextRange, TextSize};

use self::input::{Consumed, Input, NlMode};
use crate::SyntaxKind::{
    self, AT, AT_BANG, COMMENT, ELSE_KW, EOF, ERROR, ERROR_TOKEN, FAT_ARROW, FN_KW, GE, GT,
    L_BRACE, L_BRACK, L_PAREN, LOWER_IDENT, LT, NEWLINE, R_BRACE, R_BRACK, R_PAREN, SHR,
    WHITESPACE,
};
use crate::TokenSet;
use crate::event::Event;
use crate::lexer::Lexed;

/// The deepest nesting of expressions, patterns, types and blocks (E0016).
pub(crate) const MAX_DEPTH: u32 = 256;

/// Parses the tokens of `text` into events and grammar errors, in source
/// order.
pub(crate) fn parse(file: FileId, lexed: &Lexed, text: &str) -> (Vec<Event>, Vec<Diagnostic>) {
    let (events, errors, _) = parse_with_fuel(file, lexed, text);
    (events, errors)
}

/// [`parse`], also saying whether the fuel ran out (a parser bug; tests
/// check that it never does).
fn parse_with_fuel(file: FileId, lexed: &Lexed, text: &str) -> (Vec<Event>, Vec<Diagnostic>, bool) {
    let mut p = Parser::new(file, lexed, text);
    grammar::source_file(&mut p);
    let out_of_fuel = p.input.out_of_fuel();
    let mut errors = p.errors;
    errors.sort_by_key(|d| d.primary_span().map(|s| s.range.start()));
    explain_reserved_words(lexed, text, &mut errors);
    explain_contract_keywords(lexed, text, &mut errors);
    habits::explain_habits(lexed, text, &mut errors);
    (p.events, errors, out_of_fuel)
}

/// Adds the reserved word's help (§2.4, D-128) to a grammar error (E0013,
/// E0014) at a reserved word, right after one on the same line, or right
/// after a parenthesized group that follows one on the same line. `if` in
/// `if n > 0 { … }` is a name, so the error is at `n`; in `if (n > 0) {`
/// the parser reads a call, so the error is at `{`. Either way the help
/// says that Cheby has no `if`. A reserved word where a name is bound is
/// reported by name resolution (E0007), not here.
fn explain_reserved_words(lexed: &Lexed, text: &str, errors: &mut [Diagnostic]) {
    let tokens = lexed.tokens();
    for diag in errors {
        if diag.code != codes::SYNTAX_ERROR && diag.code != codes::UNEXPECTED_LINE_BREAK {
            continue;
        }
        // The grammar's help names the habit, such as `when` for `if` in
        // an arm (D-2184).
        if !diag.helps.is_empty() {
            continue;
        }
        let Some(span) = diag.primary_span() else {
            continue;
        };
        let at = span.range.start();
        // The first token that starts at or after the error.
        let next = tokens.partition_point(|t| t.start < at);
        let here = (matches!(lexed.kind(next), LOWER_IDENT | ELSE_KW)
            && lexed.range(next).start() == at)
            .then_some(next);
        let previous = next.checked_sub(1).and_then(|i| previous_on_line(lexed, i));
        let before = previous.filter(|&i| lexed.kind(i) == LOWER_IDENT);
        let before_group = previous
            .filter(|&i| lexed.kind(i) == R_PAREN)
            .and_then(|close| matching_open_paren(lexed, close))
            .and_then(|open| open.checked_sub(1))
            .and_then(|i| previous_on_line(lexed, i))
            .filter(|&i| lexed.kind(i) == LOWER_IDENT);
        let help = [here, before, before_group]
            .into_iter()
            .flatten()
            .find_map(|i| {
                let after_at = i
                    .checked_sub(1)
                    .is_some_and(|prev| matches!(lexed.kind(prev), AT | AT_BANG));
                if after_at {
                    return None; // An attribute name binds nothing (D-435).
                }
                crate::names::reserved_word_help(lexed.text(text, i))
            });
        if let Some(help) = help {
            diag.helps.push(cheby_diag::Help {
                message: help,
                edits: Vec::new(),
                fix: false,
            });
        }
    }
}

/// Adds a help to a grammar error (E0013) at a keyword of contracts,
/// `requires`, `ensures`, `decreases` or `invariant`, or at `where`, that
/// has none: the word is most likely a name from before it was a keyword
/// (D-2338, D-2522), or, for `where` before `T:`, bounds written as
/// another language writes them (D-2674). A clause in the wrong place has
/// a help of its own (D-2582).
fn explain_contract_keywords(lexed: &Lexed, text: &str, errors: &mut [Diagnostic]) {
    let tokens = lexed.tokens();
    for diag in errors {
        if diag.code != codes::SYNTAX_ERROR || !diag.helps.is_empty() {
            continue;
        }
        let Some(span) = diag.primary_span() else {
            continue;
        };
        let at = span.range.start();
        let next = tokens.partition_point(|t| t.start < at);
        if lexed.range(next).start() != at {
            continue;
        }
        let kind = lexed.kind(next);
        let message = if kind == SyntaxKind::WHERE_KW {
            // D-2674: Rust's and Haskell's `where` after a signature.
            let after = |n: usize| {
                (next.saturating_add(1)..tokens.len())
                    .filter(|&i| !lexed.kind(i).is_trivia())
                    .nth(n)
                    .map(|i| lexed.kind(i))
            };
            if after(0) == Some(SyntaxKind::UPPER_IDENT) && after(1) == Some(SyntaxKind::COLON) {
                "Cheby has no `where` clause for bounds; write them on the type parameters, as in \
                 `fn show<T: Show>(value: T)`"
                    .to_owned()
            } else {
                "`where` is a keyword of refined aliases and cannot be a name; choose another name"
                    .to_owned()
            }
        } else if recovery::CLAUSE_KEYWORDS.contains(kind) {
            format!(
                "`{}` is a keyword of contracts and cannot be a name; choose another name",
                lexed.text(text, next)
            )
        } else {
            continue;
        };
        diag.helps.push(cheby_diag::Help {
            message,
            edits: Vec::new(),
            fix: false,
        });
    }
}

/// The last token at or before raw index `i` that is not whitespace or a
/// comment, if no line break comes first.
fn previous_on_line(lexed: &Lexed, i: usize) -> Option<usize> {
    (0..=i)
        .rev()
        .find(|&j| !matches!(lexed.kind(j), WHITESPACE | COMMENT))
        .filter(|&j| lexed.kind(j) != NEWLINE)
}

/// The `(` that the `)` at raw index `close` closes, on the same line.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn matching_open_paren(lexed: &Lexed, close: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for j in (0..=close).rev() {
        match lexed.kind(j) {
            R_PAREN => depth = depth.checked_add(1)?,
            L_PAREN => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(j);
                }
            }
            NEWLINE => return None,
            _ => {}
        }
    }
    None
}

pub(crate) struct Parser<'a> {
    file: FileId,
    input: Input<'a>,
    lexed: &'a Lexed,
    events: Vec<Event>,
    errors: Vec<Diagnostic>,
    /// The raw index of the last error, to report one error per token.
    last_error_raw: Option<usize>,
    /// The end of the last token read that is not a line break.
    prev_end: TextSize,
    depth: u32,
    too_deep_reported: bool,
    /// Whether the file ends inside an unterminated string or raw string,
    /// which the lexer reported (E0010). Errors at the end of the file are
    /// then only consequences, and are not reported.
    ends_in_string: bool,
    /// The kinds of the delimiters the grammar opened and has not closed
    /// yet, innermost last.
    open_delims: Vec<SyntaxKind>,
    /// What matching the raw `{` and `}` tokens says about the file.
    braces: Braces,
    /// Set when the depth limit stopped parsing (E0016). The errors that
    /// follow until the next top-level item are consequences, and are not
    /// reported.
    unwinding: bool,
    /// A help line for the error reported at the token with this raw
    /// index, if one is, set by the grammar before the caller reports it
    /// (D-1657).
    pending_help: Option<PendingHelp>,
}

/// A help the grammar sets for the error its caller reports at a token
/// (D-1657), with the edit that applies it, if it has one (D-1694).
#[derive(Clone)]
struct PendingHelp {
    /// The raw index of the token.
    raw: usize,
    help: String,
    /// The token's range and its replacement.
    edit: Option<(TextRange, String)>,
}

/// The `{` and `}` tokens of the file matched like brackets, ignoring the
/// grammar: each `}` closes the nearest open `{`. Recovery uses it to tell
/// whether a body can still be closed later in the file.
#[derive(Default)]
struct Braces {
    /// Raw indices of the `{` that no `}` closes, ascending.
    unmatched: Vec<usize>,
    /// Raw indices of the `{` whose `}` starts a line indented differently
    /// from the line of the `{`, ascending. When a body is never closed,
    /// one of these is likely the brace whose `}` is missing.
    misindented: Vec<usize>,
}

impl Braces {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    fn new(lexed: &Lexed, text: &str) -> Self {
        let mut braces = Self::default();
        // Open braces with the indentation of their line.
        let mut stack: Vec<(usize, usize)> = Vec::new();
        let mut indent = 0_usize;
        let mut line_start = true;
        for raw in 0..lexed.len() {
            let kind = lexed.kind(raw);
            match kind {
                NEWLINE => {
                    indent = 0;
                    line_start = true;
                    continue;
                }
                WHITESPACE if line_start => {
                    indent = lexed.text(text, raw).len();
                    continue;
                }
                L_BRACE => stack.push((raw, indent)),
                R_BRACE => {
                    if let Some((open, open_indent)) = stack.pop()
                        && line_start
                        && open_indent != indent
                    {
                        braces.misindented.push(open);
                    }
                }
                _ => {}
            }
            line_start = false;
        }
        braces.misindented.sort_unstable();
        braces.unmatched = stack.into_iter().map(|(raw, _)| raw).collect();
        braces
    }
}

/// An open node. Complete it with [`Marker::complete`] or drop it with
/// [`Marker::abandon`]; a marker that is simply dropped leaves no node.
#[must_use]
pub(crate) struct Marker {
    pos: usize,
}

/// A finished node, which can still be wrapped with [`Self::precede`].
#[derive(Clone, Copy)]
pub(crate) struct CompletedMarker {
    pos: usize,
}

/// An opened delimiter, closed with [`Parser::close_delim`].
#[must_use]
#[derive(Clone, Copy)]
pub(crate) struct Delim {
    mode_depth: usize,
    /// The depth of [`Parser::open_delims`] before this delimiter.
    stack_depth: usize,
    open: SyntaxKind,
    /// The raw index of the opening token.
    raw: usize,
    range: TextRange,
}

impl Marker {
    pub(crate) fn complete(self, p: &mut Parser<'_>, kind: SyntaxKind) -> CompletedMarker {
        if let Some(event) = p.events.get_mut(self.pos) {
            *event = Event::Start {
                kind,
                forward_parent: None,
            };
        }
        p.events.push(Event::Finish);
        CompletedMarker { pos: self.pos }
    }

    /// Drops the node. Its children stay, in the parent.
    pub(crate) fn abandon(self, p: &mut Parser<'_>) {
        if self.pos.checked_add(1) == Some(p.events.len()) {
            p.events.pop();
        }
    }
}

impl CompletedMarker {
    /// Opens a new node that starts before this one and will contain it.
    pub(crate) fn precede(self, p: &mut Parser<'_>) -> Marker {
        let m = p.start();
        let distance = m
            .pos
            .checked_sub(self.pos)
            .and_then(|d| u32::try_from(d).ok())
            .and_then(NonZeroU32::new);
        if let Some(Event::Start { forward_parent, .. }) = p.events.get_mut(self.pos) {
            *forward_parent = distance;
        }
        m
    }
}

impl<'a> Parser<'a> {
    fn new(file: FileId, lexed: &'a Lexed, text: &'a str) -> Self {
        let ends_in_string = lexed
            .errors()
            .iter()
            .any(|d| d.code == codes::UNTERMINATED_STRING);
        Self {
            file,
            input: Input::new(lexed, text),
            lexed,
            events: Vec::with_capacity(lexed.len().saturating_mul(2)),
            errors: Vec::new(),
            last_error_raw: None,
            prev_end: 0,
            depth: 0,
            too_deep_reported: false,
            ends_in_string,
            open_delims: Vec::new(),
            braces: Braces::new(lexed, text),
            unwinding: false,
            pending_help: None,
        }
    }

    // ---- markers ----------------------------------------------------------

    pub(crate) fn start(&mut self) -> Marker {
        let pos = self.events.len();
        self.events.push(Event::Tombstone);
        Marker { pos }
    }

    // ---- lookahead --------------------------------------------------------

    pub(crate) fn current(&self) -> SyntaxKind {
        self.input.current().kind
    }

    pub(crate) fn nth(&self, n: usize) -> SyntaxKind {
        self.input.nth(n)
    }

    pub(crate) fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    pub(crate) fn at_ts(&self, set: TokenSet) -> bool {
        set.contains(self.current())
    }

    pub(crate) fn nth_at(&self, n: usize, kind: SyntaxKind) -> bool {
        self.nth(n) == kind
    }

    /// Whether the current `{` is closed by a `}` that more of the line
    /// follows, as in `{ 1 } {` or `{ 1 } + x`. A `{` whose `}` ends the
    /// line, closes an enclosing delimiter or is never closed is more
    /// likely a body than a block in an expression.
    pub(crate) fn brace_group_continues_line(&self) -> bool {
        self.input
            .after_matching_brace()
            .is_some_and(|next| !matches!(next, NEWLINE | EOF | R_BRACE | R_PAREN | R_BRACK))
    }

    /// Whether the current token is the first of its line.
    pub(crate) fn at_line_start(&self) -> bool {
        self.input.current().line_start
    }

    /// The current token text, for messages.
    pub(crate) fn current_text(&self) -> &'a str {
        self.input.current_text()
    }

    /// A value that changes whenever a token is consumed, for progress
    /// checks.
    pub(crate) fn position(&self) -> (usize, u8) {
        self.input.position()
    }

    // ---- consuming --------------------------------------------------------

    /// Consumes the current token, whatever it is. Does nothing at the end.
    pub(crate) fn bump_any(&mut self) {
        let consumed = self.input.advance(false);
        self.emit(consumed);
    }

    /// Consumes the current token, which the caller checked is `kind`.
    pub(crate) fn bump(&mut self, kind: SyntaxKind) {
        debug_assert_eq!(self.current(), kind, "bump of the wrong kind");
        self.bump_any();
    }

    /// Consumes the current token as a binary operator, so that a line break
    /// after it continues the line (§2.8).
    pub(crate) fn bump_binop(&mut self) {
        let consumed = self.input.advance(true);
        self.emit(consumed);
    }

    pub(crate) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump_any();
            true
        } else {
            false
        }
    }

    /// Consumes `kind` or reports that it is missing.
    pub(crate) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.expected(kind.describe());
        false
    }

    fn emit(&mut self, consumed: Consumed) {
        match consumed {
            Consumed::Nothing => {}
            Consumed::Whole { raw } => {
                let range = self.lexed.range(raw);
                if self.lexed.kind(raw) != NEWLINE {
                    self.prev_end = range.end();
                }
                self.events.push(Event::Token { raw: raw_u32(raw) });
            }
            Consumed::Part {
                raw,
                kind,
                offset,
                len,
            } => {
                let start = self
                    .lexed
                    .range(raw)
                    .start()
                    .saturating_add(u32::from(offset));
                self.prev_end = start.saturating_add(u32::from(len));
                self.events.push(Event::Split {
                    raw: raw_u32(raw),
                    kind,
                    offset,
                    len,
                });
            }
        }
    }

    // ---- delimiters -------------------------------------------------------

    /// Consumes the opening delimiter `open` (`(`, `[`, `{` or a type `<`)
    /// and enters its newline mode.
    pub(crate) fn open_delim(&mut self, open: SyntaxKind) -> Delim {
        let mode_depth = self.input.mode_depth();
        let stack_depth = self.open_delims.len();
        let range = self.input.current_range();
        let raw = self.input.current().raw;
        self.bump_any();
        let mode = if open == L_BRACE {
            NlMode::Significant
        } else {
            NlMode::Ignore
        };
        self.input.push_mode(mode);
        self.open_delims.push(open);
        Delim {
            mode_depth,
            stack_depth,
            open,
            raw,
            range,
        }
    }

    /// Whether the current token is a `)` or `]` that closes a delimiter
    /// the grammar opened. A body inside it ends there, unclosed, so that
    /// the enclosing list can take its closer.
    pub(crate) fn at_enclosing_closer(&self) -> bool {
        let current = self.current();
        matches!(current, R_PAREN | R_BRACK)
            && self.open_delims.iter().any(|&open| closer(open) == current)
    }

    /// Whether no `}` anywhere later in the file closes the `{` of `delim`
    /// when braces are matched like brackets ([`Braces`]).
    pub(crate) fn never_closed(&self, delim: &Delim) -> bool {
        delim.open == L_BRACE && self.braces.unmatched.binary_search(&delim.raw).is_ok()
    }

    /// Whether the current token is the first character of its line, where
    /// `cheby fmt` puts items and never local functions.
    /// Whether an `@` here starts attributes of an entry of a list or
    /// body whose entries start with `first` (variants, record fields,
    /// interface functions), rather than the next item after a missing
    /// `}`. Items are in column 1, where `cheby fmt` puts them, and
    /// entries are indented.
    pub(crate) fn at_member_attr(&self, first: TokenSet) -> bool {
        self.at(AT) && first.contains(AT) && !self.at_column_one()
    }

    pub(crate) fn at_column_one(&self) -> bool {
        let raw = self.input.current().raw;
        raw.checked_sub(1)
            .is_none_or(|prev| self.lexed.kind(prev) == NEWLINE)
    }

    /// Whether the current token closes `delim`. A type `<` is also closed
    /// by the first half of `>>` or `>=` (§2.6).
    pub(crate) fn at_close(&self, delim: &Delim) -> bool {
        let close = closer(delim.open);
        let current = self.current();
        current == close || (delim.open == LT && matches!(current, SHR | GE))
    }

    /// Consumes the closing delimiter of `delim`, or reports E0015, and
    /// leaves its newline mode either way.
    pub(crate) fn close_delim(&mut self, delim: Delim) {
        let close = closer(delim.open);
        // The closer is read in the delimiter's mode; the token after it is
        // decided in the enclosing mode, because the input is lazy.
        if self.at_close(&delim) {
            if delim.open == LT {
                let consumed = self.input.split_gt();
                self.emit(consumed);
            } else {
                self.bump_any();
            }
            self.input.truncate_modes(delim.mode_depth);
            self.open_delims.truncate(delim.stack_depth);
            return;
        }
        let open_text = delim.open.fixed_text().unwrap_or_default();
        let close_text = close.fixed_text().unwrap_or_default();
        let mut diag =
            Diagnostic::new(codes::UNCLOSED_DELIMITER, format!("unclosed `{open_text}`"))
                .with_primary(self.error_span(), format!("expected `{close_text}`"))
                .with_secondary(
                    Span::new(self.file, delim.range),
                    format!("this `{open_text}` is never closed"),
                );
        if let Some(range) = self.likely_unclosed_brace(&delim) {
            diag = diag
                .with_secondary(
                    Span::new(self.file, range),
                    "this `{` may be the one missing its `}`",
                )
                .with_note(
                    "the `}` that closes it is indented differently from the line of the `{`",
                );
        }
        self.push_error(diag, true);
        self.input.truncate_modes(delim.mode_depth);
        self.open_delims.truncate(delim.stack_depth);
    }

    /// For a `{` that is never closed, the first `{` inside its body whose
    /// `}` is indented differently ([`Braces::misindented`]): with
    /// formatted code, the `}` taken to close it most likely belongs to an
    /// enclosing brace, and its own `}` is the one missing.
    fn likely_unclosed_brace(&self, delim: &Delim) -> Option<TextRange> {
        if !self.never_closed(delim) {
            return None;
        }
        let current = self.input.current().raw;
        let misindented = &self.braces.misindented;
        let first = misindented.partition_point(|&raw| raw <= delim.raw);
        let raw = *misindented.get(first)?;
        (raw < current).then(|| self.lexed.range(raw))
    }

    // ---- errors -----------------------------------------------------------

    /// The span an error at the current token points at: the token, or an
    /// empty span after the previous token for a line break or the end.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    fn error_span(&self) -> Span {
        let range = match self.current() {
            NEWLINE | EOF => TextRange::empty(self.prev_end),
            _ => self.input.current_range(),
        };
        Span::new(self.file, range)
    }

    /// The span an "expected …" error at the current token points at: as
    /// [`Self::error_span`], except that a `}` after a skipped line break
    /// that closes an open `{` gets an empty span after the previous token,
    /// on the line being written rather than on the `}` (D-1513). The end of
    /// the file already gets one.
    ///
    /// A `}` closes an open `{` when [`Self::open_delims`] holds one: every
    /// `{` the grammar reads goes through [`Self::open_delim`], and a `}`
    /// closes the innermost open `{`, leaving any `(`, `[` or `<` inside it
    /// unclosed (E0015). A `}` that closes nothing, such as a stray one at
    /// the top level, keeps the error on itself (D-1519).
    fn expected_span(&self) -> Span {
        let current = self.input.current();
        if current.kind == R_BRACE && current.line_start && self.open_delims.contains(&L_BRACE) {
            return Span::new(self.file, TextRange::empty(self.prev_end));
        }
        self.error_span()
    }

    /// Records `diag` unless an error was already reported at this token,
    /// or the token is an error token the lexer reported (unless `always`).
    fn push_error(&mut self, diag: Diagnostic, always: bool) {
        let current = self.input.current();
        if self.last_error_raw == Some(current.raw) {
            return;
        }
        if !always && current.kind == ERROR_TOKEN {
            return;
        }
        if current.kind == EOF && self.ends_in_string {
            return;
        }
        if self.unwinding {
            return;
        }
        self.last_error_raw = Some(current.raw);
        let diag = match self
            .pending_help
            .take_if(|pending| pending.raw == current.raw)
        {
            Some(PendingHelp {
                help,
                edit: Some((range, replacement)),
                ..
            }) => diag.with_fix(help, self.span(range), replacement),
            Some(PendingHelp {
                help, edit: None, ..
            }) => diag.with_help(help),
            None => diag,
        };
        self.errors.push(diag);
    }

    /// Adds `help` to the error that a caller reports at the current
    /// token, if one does: the grammar knows the habit behind a token that
    /// only its caller rejects, such as `<>` after a string pattern
    /// (D-1657).
    pub(crate) fn help_at_current(&mut self, help: impl Into<String>) {
        self.pending_help = Some(PendingHelp {
            raw: self.input.current().raw,
            help: help.into(),
            edit: None,
        });
    }

    /// As [`Self::help_at_current`], with an edit that replaces the current
    /// token with `replacement` (D-1694).
    pub(crate) fn suggest_at_current(
        &mut self,
        help: impl Into<String>,
        replacement: impl Into<String>,
    ) {
        self.pending_help = Some(PendingHelp {
            raw: self.input.current().raw,
            help: help.into(),
            edit: Some((self.input.current_range(), replacement.into())),
        });
    }

    /// How deep in brackets the outermost `=>` or `->` of this clause
    /// stands, from the current token to the end of its line, or `None`
    /// without one (D-3084). A line goes on inside brackets, and a clause
    /// ends before its `as` message.
    pub(crate) fn arrow_ahead(&self) -> Option<usize> {
        let mut depth = 0_usize;
        let mut found: Option<usize> = None;
        for raw in self.input.current().raw..self.lexed.len() {
            let kind = self.lexed.kind(raw);
            if matches!(kind, L_PAREN | L_BRACK | L_BRACE) {
                depth = depth.saturating_add(1);
            } else if matches!(kind, R_PAREN | R_BRACK | R_BRACE) {
                let Some(outer) = depth.checked_sub(1) else {
                    break;
                };
                depth = outer;
            } else if matches!(kind, FAT_ARROW | SyntaxKind::THIN_ARROW) {
                found = Some(found.map_or(depth, |least| least.min(depth)));
            }
            if found == Some(0) || (depth == 0 && matches!(kind, NEWLINE | EOF | SyntaxKind::AS_KW))
            {
                break;
            }
        }
        found
    }

    /// The number of errors so far, for [`Self::errors_from`].
    pub(crate) const fn error_count(&self) -> usize {
        self.errors.len()
    }

    /// Takes the errors reported since `error_count` gave `at`.
    pub(crate) fn errors_from(&mut self, at: usize) -> Vec<Diagnostic> {
        self.errors.split_off(at.min(self.errors.len()))
    }

    /// Whether a `=>` follows the current token on its line (D-2185).
    pub(crate) fn fat_arrow_later_on_line(&self) -> bool {
        let from = self.input.current().raw.saturating_add(1);
        (from..self.lexed.len())
            .map(|raw| self.lexed.kind(raw))
            .take_while(|&kind| !matches!(kind, NEWLINE | EOF))
            .any(|kind| kind == FAT_ARROW)
    }

    /// Whether only whitespace and comments follow the current token on its
    /// line, as for the edit of `;` (D-2185).
    pub(crate) fn ends_line(&self) -> bool {
        let from = self.input.current().raw.saturating_add(1);
        (from..self.lexed.len())
            .map(|raw| self.lexed.kind(raw))
            .find(|&kind| !matches!(kind, WHITESPACE | COMMENT))
            .is_none_or(|kind| matches!(kind, NEWLINE | EOF))
    }

    /// Whether the token before the current one ends where it starts, with
    /// no space between.
    pub(crate) fn touches_previous(&self) -> bool {
        self.prev_end == self.input.current_range().start()
    }

    /// Whether an error was already reported at the current token.
    pub(crate) fn error_at_current(&self) -> bool {
        self.last_error_raw == Some(self.input.current().raw)
    }

    /// Reports a finished diagnostic, positioned by the caller. It does not
    /// count as the error at the current token.
    pub(crate) fn report(&mut self, diag: Diagnostic) {
        self.errors.push(diag);
    }

    /// The span of the current token, for diagnostics built by the caller.
    pub(crate) fn current_span(&self) -> Span {
        self.error_span()
    }

    /// The span of `range` in this file.
    pub(crate) const fn span(&self, range: TextRange) -> Span {
        Span::new(self.file, range)
    }

    /// The end of the last significant token consumed.
    pub(crate) const fn prev_end(&self) -> TextSize {
        self.prev_end
    }

    /// The source text of `range`, for diagnostics that quote the code.
    pub(crate) fn text_of(&self, range: TextRange) -> &'a str {
        self.input.text_of(range)
    }

    /// The range of the current token.
    pub(crate) fn current_range(&self) -> TextRange {
        self.input.current_range()
    }

    /// Reports "expected `what`, found …" at the current token. A line
    /// break gets E0014 with the continuation rules (§2.8). A `}` that
    /// closes an open `{`, or the end of the file, after a line break is
    /// reported at the end of the line before it (D-1513, D-1519).
    pub(crate) fn expected(&mut self, what: &str) {
        let found = self.current();
        let diag = if found == NEWLINE {
            Diagnostic::new(codes::UNEXPECTED_LINE_BREAK, "unexpected line break")
                .with_primary(self.error_span(), format!("expected {what}"))
                .with_note(
                    "a line continues only inside `(`, `[` or type `<…>`, after an operator, \
                     `,`, `=`, `=>`, `->` or `<-`, or before a line starting with `|>`, `&&` or \
                     `||`",
                )
        } else {
            Diagnostic::new(
                codes::SYNTAX_ERROR,
                format!("expected {what}, found {}", found.describe()),
            )
            .with_primary(self.expected_span(), "")
        };
        self.push_error(diag, false);
    }

    // ---- recovery ---------------------------------------------------------

    /// Skips tokens into an `ERROR` node until the current token is in
    /// `stop` outside any delimiter opened while skipping, or is an item
    /// keyword at the start of a line (if `items`), or the end. Delimiters
    /// are skipped as balanced groups, entering their newline modes. Does
    /// nothing, and makes no node, if already at a stop.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn skip_until(&mut self, stop: TokenSet, items: bool) {
        let m = self.start();
        let entry = self.input.mode_depth();
        let mut open: Vec<SyntaxKind> = Vec::new();
        let mut skipped = false;
        loop {
            let kind = self.current();
            if kind == EOF {
                break;
            }
            if items && self.at_item_recovery() {
                break;
            }
            if open.is_empty() && stop.contains(kind) {
                break;
            }
            match kind {
                L_PAREN | L_BRACK | L_BRACE => {
                    let mode = if kind == L_BRACE {
                        NlMode::Significant
                    } else {
                        NlMode::Ignore
                    };
                    self.bump_any();
                    self.input.push_mode(mode);
                    open.push(kind);
                }
                R_PAREN | R_BRACK | R_BRACE => {
                    // A closer of a group opened here closes it (and any
                    // group inside it left open). Another one belongs to an
                    // enclosing construct: stop there if it is a stop
                    // token or closes a delimiter the grammar opened, or
                    // skip it as stray.
                    let Some(at) = open.iter().rposition(|&o| closer(o) == kind) else {
                        if stop.contains(kind)
                            || self.open_delims.iter().any(|&o| closer(o) == kind)
                        {
                            break;
                        }
                        self.bump_any();
                        skipped = true;
                        continue;
                    };
                    self.bump_any();
                    open.truncate(at);
                    let depth = entry.saturating_add(open.len());
                    self.input.truncate_modes(depth);
                }
                _ => self.bump_any(),
            }
            skipped = true;
        }
        self.input.truncate_modes(entry);
        if skipped {
            m.complete(self, ERROR);
        } else {
            m.abandon(self);
        }
    }

    /// Consumes the current token into an `ERROR` node (used to make
    /// progress where nothing else applies).
    pub(crate) fn bump_error(&mut self) {
        if self.at(EOF) {
            return;
        }
        let m = self.start();
        self.bump_any();
        m.complete(self, ERROR);
    }

    /// Whether the current token is an item keyword at the start of a line,
    /// where item-level recovery resumes (§4.6 of the design). `fn` counts
    /// only before a name: `fn(` starts a closure.
    pub(crate) fn at_item_recovery(&self) -> bool {
        self.at_line_start()
            && self.at_ts(recovery::ITEM_RECOVERY)
            && (!self.at(FN_KW) || self.nth_at(1, LOWER_IDENT))
    }

    // ---- depth limit ------------------------------------------------------

    /// Enters one level of nesting. Above [`MAX_DEPTH`], reports E0016 once,
    /// skips to the closing delimiter of the current construct, an item
    /// keyword at the start of a line, or the end, and returns `false`; the
    /// caller then returns without parsing. Until the next top-level item,
    /// further errors are consequences and are not reported.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn enter(&mut self) -> bool {
        if self.depth < MAX_DEPTH {
            self.depth = self.depth.saturating_add(1);
            return true;
        }
        if !self.too_deep_reported {
            self.too_deep_reported = true;
            let diag = Diagnostic::new(codes::NESTING_TOO_DEEP, "code nested too deeply")
                .with_primary(self.error_span(), "")
                .with_note(format!("the parser allows {MAX_DEPTH} levels of nesting"))
                .with_help(
                    "name intermediate results with `let`, or split the code into functions",
                );
            self.push_error(diag, true);
        }
        self.unwinding = true;
        let m = self.start();
        let mut open = 0_u32;
        let mut skipped = false;
        loop {
            if open == 0 && self.at_item_recovery() {
                break;
            }
            match self.current() {
                EOF => break,
                L_PAREN | L_BRACK | L_BRACE => open = open.saturating_add(1),
                R_PAREN | R_BRACK | R_BRACE => {
                    if open == 0 {
                        break;
                    }
                    open = open.saturating_sub(1);
                }
                _ => {}
            }
            self.bump_any();
            skipped = true;
        }
        if skipped {
            m.complete(self, ERROR);
        } else {
            m.abandon(self);
        }
        false
    }

    pub(crate) fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Reports errors again after the depth limit stopped parsing: called
    /// at the start of each top-level item.
    pub(crate) fn end_unwinding(&mut self) {
        self.unwinding = false;
    }
}

/// The closing delimiter of `open`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
const fn closer(open: SyntaxKind) -> SyntaxKind {
    match open {
        L_PAREN => R_PAREN,
        L_BRACK => R_BRACK,
        L_BRACE => R_BRACE,
        _ => GT,
    }
}

/// A raw token index as stored in events. Lexed files come from a
/// `SourceMap`, so the index fits.
fn raw_u32(raw: usize) -> u32 {
    u32::try_from(raw).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
