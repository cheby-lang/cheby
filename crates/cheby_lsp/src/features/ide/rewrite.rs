//! Shared rewrite helpers and the token check (G2 plan §1.7): the drafts
//! of habit rewrites and refactors, applied in memory, reparsed and
//! checked, so that no rewrite changes a byte inside a token, lets a
//! comment swallow code or drops a comment (D-1401; R-1, R-2).
//!
//! The habit rewrites (`habits`) write whole replacements, a [`Draft`],
//! and [`check`] answers whether one is offered. The refactors
//! (`refactor`) write [`Replacement`]s, each a sequence of [`Piece`]s:
//! slices of the text kept byte for byte, and new text. [`render`] writes
//! one, with a line break after a kept slice that ends in a comment (R-2),
//! and [`check_draft`] applies them in memory, reparses, and checks:
//!
//! - each kept slice inside its own replacement's range, and no code kept
//!   twice (D-498);
//! - no new grammar error, and none in the text of a replacement;
//! - the [`Shape`] at the first replacement;
//! - the token check: in each replaced range of the result, the tokens
//!   that are neither white space, a line break nor a comment, kinds and
//!   texts both, are those of each kept slice of the text, then those of
//!   each written piece lexed alone, in piece order. A string over lines
//!   whose inner lines moved, or a `)` that a `//` comment swallowed, fails
//!   it (R-1, R-2);
//! - the comments, `//`, `///` and `//!` alike, by their texts, so a
//!   rewrite that drops one is refused (D-1401);
//! - a line break that `render` adds after a kept comment must end
//!   nothing: the file parses to the same nodes without the comment and
//!   the break, so the break cannot start a new statement (R-2).
//!
//! [`Drafted`] then holds the raw edits and the range of each written piece
//! in the edited text, which `verify` takes (P-1). [`adds_nested_calls`]
//! is D-2161's check on the whole rewritten file: syntax validation's own
//! W0015 (D-1954), counted before and after.

use std::sync::Arc;

use cheby_driver::analysis::codes;
use cheby_driver::analysis::{FileId, TextRange, TextSize};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};

use super::Refusal;

/// The reason a rewrite that would lose a comment is disabled (D-1401,
/// D-1690), and a refactor's refusal on resolve for the same reason.
pub(crate) const DROPS_A_COMMENT: &str = "this would drop a comment";

/// A rewrite before its checks: replacements of ranges of the file's text.
pub(crate) struct Draft {
    /// Its title (D-1736).
    pub(crate) title: String,
    /// It rewrites a grammar error, so the file's count of them must drop.
    pub(crate) grammar: bool,
    /// The row marks it preferred.
    pub(crate) preferred: bool,
    /// The ranges and their replacements.
    pub(crate) edits: Vec<(TextRange, String)>,
    /// What the rewritten file must hold where the first edit starts.
    pub(crate) shape: Shape,
    /// Its edits come on resolve, where the frame checks them through
    /// `verify`: the `for` rewrite, whose closure must check (D-1753).
    pub(crate) verified: bool,
}

/// A check of the rewritten file's tree at the first edit's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Nothing more than the counts.
    Any,
    /// A statement that is the last of the body block of a function, a
    /// local function or a closure: a `return` removed (D-1401).
    LastInBody,
    /// A `guard` statement of such a block, with a statement after it.
    GuardInBody,
}

/// The file's counts before any rewrite.
#[derive(Clone, Copy)]
pub(crate) struct Counts {
    /// Grammar errors (class G).
    errors: usize,
    /// `COMMENT`, `DOC_COMMENT` and `MODULE_DOC` tokens.
    comments: usize,
}

/// The grammar errors and comments of `text`.
pub(crate) fn counts(file: FileId, text: &str) -> Counts {
    let parsed = cheby_syntax::parse(file, Arc::from(text));
    Counts {
        errors: parsed.errors().len(),
        comments: comments(parsed.tree().root()),
    }
}

/// The comment tokens under `root`: `COMMENT`, `DOC_COMMENT` and
/// `MODULE_DOC`, as `field_path` counts them (G2 plan §1.7).
pub(crate) fn comments(root: SyntaxNode<'_>) -> usize {
    root.tokens()
        .filter(|t| matches!(t.kind(), K::COMMENT | K::DOC_COMMENT | K::MODULE_DOC))
        .count()
}

/// How a draft came through its checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checked {
    /// It is offered.
    Offered,
    /// It is offered `disabled`: it would drop a comment.
    DropsAComment,
}

/// The checks of a habit's `draft` (`habits`' module doc): `None` when
/// it is not offered.
pub(crate) fn check(
    tree: &SyntaxTree,
    text: &str,
    draft: &Draft,
    before: Counts,
) -> Option<Checked> {
    let new = applied(text, &draft.edits)?;
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(new.as_str()));
    let errors = parsed.errors().len();
    if (draft.grammar && errors >= before.errors) || errors > before.errors {
        return None;
    }
    // What the rewrite wrote must parse: a lower count alone would pass a
    // rewrite that trades two errors for a new one of its own (T-1).
    let written = written(&draft.edits)?;
    let in_written = parsed.errors().iter().any(|error| {
        error.primary_span().is_some_and(|span| {
            written
                .iter()
                .any(|w| span.range.start() <= w.end() && w.start() <= span.range.end())
        })
    });
    if in_written {
        return None;
    }
    let at = draft.edits.iter().map(|(range, _)| range.start()).min()?;
    if !shaped(parsed.tree().root(), at, draft.shape) {
        return None;
    }
    Some(if comments(parsed.tree().root()) == before.comments {
        Checked::Offered
    } else {
        Checked::DropsAComment
    })
}

/// The ranges of the rewritten text that `edits` wrote, ascending.
pub(crate) fn written(edits: &[(TextRange, String)]) -> Option<Vec<TextRange>> {
    let mut sorted: Vec<&(TextRange, String)> = edits.iter().collect();
    sorted.sort_by_key(|(range, _)| (range.start(), range.end()));
    let mut out = Vec::with_capacity(sorted.len());
    // How far the text after the edits so far has moved, as a signed sum.
    let mut grown = 0_i64;
    for (range, replacement) in sorted {
        let start = i64::from(range.start()).checked_add(grown)?;
        let len = i64::try_from(replacement.len()).ok()?;
        let end = start.checked_add(len)?;
        out.push(TextRange::new(
            u32::try_from(start).ok()?,
            u32::try_from(end).ok()?,
        ));
        grown = grown
            .checked_add(len)?
            .checked_sub(i64::from(range.end()).checked_sub(i64::from(range.start()))?)?;
    }
    Some(out)
}

/// `text` with `edits` applied, or `None` when they overlap or leave the
/// text.
pub(crate) fn applied(text: &str, edits: &[(TextRange, String)]) -> Option<String> {
    let mut sorted: Vec<&(TextRange, String)> = edits.iter().collect();
    sorted.sort_by_key(|(range, _)| (range.start(), range.end()));
    let mut out = String::with_capacity(text.len());
    let mut at = 0_usize;
    for (range, replacement) in sorted {
        let start = usize::try_from(range.start()).ok()?;
        let end = usize::try_from(range.end()).ok()?;
        out.push_str(text.get(at..start)?);
        out.push_str(replacement);
        at = end;
    }
    out.push_str(text.get(at..)?);
    Some(out)
}

/// Whether the tree `root` holds what `shape` asks for at `at`.
pub(crate) fn shaped(root: SyntaxNode<'_>, at: TextSize, shape: Shape) -> bool {
    let statement = || {
        let token = root.token_at_offset(at)?;
        let node = token
            .parent()?
            .ancestors()
            .find(|n| n.parent().is_some_and(|p| p.kind() == K::BLOCK))?;
        (node.text_range().start() == at && is_body_block(node.parent()?)).then_some(node)
    };
    match shape {
        Shape::Any => true,
        Shape::LastInBody => statement().is_some_and(|node| node.next_sibling().is_none()),
        Shape::GuardInBody => statement()
            .is_some_and(|node| node.kind() == K::GUARD_STMT && node.next_sibling().is_some()),
    }
}

/// Whether `block` is the body of a top-level function, a local function
/// or a closure (D-1401, D-1746).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn is_body_block(block: SyntaxNode<'_>) -> bool {
    block.parent().is_some_and(|owner| match owner.kind() {
        K::FN_DECL => owner.parent().is_some_and(|p| p.kind() == K::SOURCE_FILE),
        K::CLOSURE | K::LOCAL_FN => true,
        _ => false,
    })
}

/// The whitespace that starts the line holding `offset`.
pub(crate) fn indentation(text: &str, offset: TextSize) -> &str {
    let at = usize::try_from(offset).unwrap_or(0);
    let start = text
        .get(..at)
        .and_then(|before| before.rfind('\n'))
        .map_or(0, |n| n.saturating_add(1));
    let line = text.get(start..).unwrap_or("");
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    line.get(..end).unwrap_or("")
}

/// A piece of a replacement: a slice of the text written as it is, or new
/// text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    /// A slice of the text, written byte for byte.
    Kept(TextRange),
    /// New text.
    Written(String),
}

/// `text`, which holds a type, as written pieces that the token check can
/// lex alone: a `>>` that closes two lists of type arguments is two tokens
/// in a type and one alone, so each `>` after a `>` starts a piece.
pub(crate) fn written_type(text: &str) -> Vec<Piece> {
    let mut pieces: Vec<String> = vec![String::new()];
    let mut closed = false;
    for c in text.chars() {
        if closed && c == '>' {
            pieces.push(String::new());
        }
        closed = c == '>';
        if let Some(piece) = pieces.last_mut() {
            piece.push(c);
        }
    }
    pieces.into_iter().map(Piece::Written).collect()
}

/// One replacement of a draft: `range` of the text becomes its pieces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Replacement {
    /// The replaced range of the text.
    pub range: TextRange,
    /// What replaces it, in order.
    pub pieces: Vec<Piece>,
}

/// A rendered replacement: its text, and the range of each `Written`
/// piece in it, relative to the text's start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rendered {
    /// The replacement's text.
    pub text: String,
    /// Each written piece's range in `text`.
    pub written: Vec<TextRange>,
}

/// The replacement's text: kept slices byte for byte, a line break after a
/// kept slice whose last token is a comment, no re-indentation. The
/// formatter indents the touched lines afterwards (D-1735, D-1738).
///
/// The line break is left out when what follows the slice starts with
/// one: the next piece, or the text after the replacement when the slice
/// is its last piece. A writer that means a statement to end writes its
/// own line break; [`check_draft`] refuses a draft whose added break ends
/// a statement or an arm. Written pieces that touch share one range. A
/// kept range outside the replacement's range is refused by
/// [`check_draft`] before it renders.
pub(crate) fn render(text: &str, tree: &SyntaxTree, r: &Replacement) -> Rendered {
    rendered(text, tree, r, Trailing::Break).0
}

/// What [`rendered`] does with a kept slice that ends in a comment that
/// no line break follows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trailing {
    /// Writes a line break after it (R-2), as [`render`] does.
    Break,
    /// Leaves the comment out, and the break with it: the code the pieces
    /// mean, which [`check_draft`] parses to see that the break ends
    /// nothing.
    Strip,
}

/// [`render`]'s text with `trailing`'s rule, and whether a kept slice
/// ended in a comment that no line break follows.
fn rendered(
    text: &str,
    tree: &SyntaxTree,
    r: &Replacement,
    trailing: Trailing,
) -> (Rendered, bool) {
    let mut out = Rendered::default();
    let mut broke = false;
    for (n, piece) in r.pieces.iter().enumerate() {
        match piece {
            Piece::Kept(range) => {
                let slice = range.slice(text).unwrap_or_default();
                let comment = trailing_comment(tree, *range).filter(|_| !breaks_after(text, r, n));
                match (comment, trailing) {
                    (None, Trailing::Break | Trailing::Strip) => out.text.push_str(slice),
                    (Some(_), Trailing::Break) => {
                        broke = true;
                        out.text.push_str(slice);
                        out.text.push('\n');
                    }
                    (Some(start), Trailing::Strip) => {
                        broke = true;
                        let code = TextRange::new(range.start(), start.max(range.start()));
                        out.text.push_str(code.slice(text).unwrap_or_default());
                    }
                }
            }
            Piece::Written(new) => {
                let start = len_of(&out.text);
                out.text.push_str(new);
                let end = len_of(&out.text);
                match out.written.last_mut() {
                    Some(last) if last.end() == start => *last = TextRange::new(last.start(), end),
                    Some(_) | None => out.written.push(TextRange::new(start, end)),
                }
            }
        }
    }
    (out, broke)
}

/// The length of `text` as a text size, saturated.
fn len_of(text: &str) -> TextSize {
    TextSize::try_from(text.len()).unwrap_or(TextSize::MAX)
}

/// The start of the last token of `range` that is not white space, when
/// that token is a comment.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn trailing_comment(tree: &SyntaxTree, range: TextRange) -> Option<TextSize> {
    if range.is_empty() {
        return None;
    }
    let last = range.end().checked_sub(1)?;
    let mut at = tree.root().token_at_offset(last);
    while let Some(token) = at {
        if token.text_range().end() <= range.start() {
            return None;
        }
        match token.kind() {
            K::WHITESPACE => at = token.prev_token(),
            K::COMMENT | K::DOC_COMMENT | K::MODULE_DOC => return Some(token.text_range().start()),
            _ => return None,
        }
    }
    None
}

/// Whether what follows piece `n` of `r` in the rendered text starts
/// with a line break: the next piece, or the text after `r.range`.
fn breaks_after(text: &str, r: &Replacement, n: usize) -> bool {
    let next = match n.checked_add(1).and_then(|next| r.pieces.get(next)) {
        Some(Piece::Written(new)) => new.as_str(),
        Some(Piece::Kept(range)) => range.slice(text).unwrap_or_default(),
        None => TextRange::new(r.range.end(), len_of(text))
            .slice(text)
            .unwrap_or_default(),
    };
    next.starts_with('\n') || next.starts_with("\r\n")
}

/// Whether a comment of `tree` that `replaced` touches lies in no `kept`
/// slice, so a rewrite that keeps only those slices drops it (G2 plan
/// §1.8): what listing's `Offer::drops_comment` reads, and what resolve's
/// comment check then refuses (D-1401). A comment that an end of
/// `replaced` cuts counts as dropped.
pub(crate) fn drops_comment(tree: &SyntaxTree, replaced: TextRange, kept: &[TextRange]) -> bool {
    let mut at = tree.root().token_at_offset(replaced.start());
    while let Some(token) = at {
        let place = token.text_range();
        if place.start() >= replaced.end() {
            break;
        }
        let comment = matches!(token.kind(), K::COMMENT | K::DOC_COMMENT | K::MODULE_DOC);
        if comment
            && place.end() > replaced.start()
            && !kept.iter().any(|slice| slice.contains_range(place))
        {
            return true;
        }
        at = token.next_token();
    }
    false
}

/// A checked draft: the raw edits, and each `Written` piece's range in
/// the edited text (each `Rendered.written` range moved by the edit's
/// start and by what the edits before it grew). `refactor::Resolved`
/// takes both, with the file's path (G2 plan §1.6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Drafted {
    /// The raw edits, in the order of their ranges.
    pub edits: Vec<(TextRange, String)>,
    /// Each written piece's range in the edited text, ascending.
    pub written: Vec<TextRange>,
}

/// Applies the replacements in memory, reparses, and checks: each kept
/// slice inside its own replacement's range and none kept twice, no new
/// grammar error, none in the text of the whole replacements (`habits`'
/// rule; refactors are not offered with a grammar error), the shape, the
/// token check, the comments, and that a line break [`render`] adds after
/// a kept comment ends nothing (module doc). No replacement is a draft
/// with no edit.
///
/// # Errors
///
/// A [`Refusal`] that names the failed check.
pub(crate) fn check_draft(
    tree: &SyntaxTree,
    text: &str,
    rs: &[Replacement],
    shape: Shape,
) -> Result<Drafted, Refusal> {
    let mut sorted: Vec<&Replacement> = rs.iter().collect();
    sorted.sort_by_key(|r| (r.range.start(), r.range.end()));
    if sorted
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if a.range.end() > b.range.start()))
    {
        return Err(refusal("the rewrite's replacements overlap"));
    }
    kept_in_place(&sorted)?;
    let outs: Vec<Rendered> = sorted.iter().map(|r| render(text, tree, r)).collect();
    let drafted = check_rendered(tree, text, &sorted, &outs, shape)?;
    // R-2's break must end nothing: without the comments it follows, the
    // file must parse to the same nodes (R-2). Rendering
    // builds no tree, so only a draft with such a break parses again.
    let mut broke = false;
    let bare: Vec<(TextRange, String)> = sorted
        .iter()
        .map(|r| {
            let (out, stripped) = rendered(text, tree, r, Trailing::Strip);
            broke |= stripped;
            (r.range, out.text)
        })
        .collect();
    if broke && !same_nodes(tree, text, &drafted.edits, &bare) {
        return Err(refusal("the rewrite would split code at a comment"));
    }
    Ok(drafted)
}

/// Each kept slice of `sorted` lies inside its own replacement's range,
/// and no two kept slices overlap: a refactor moves code inside the
/// construct it replaces (X §6.7), and code kept twice would run twice
/// (D-498).
fn kept_in_place(sorted: &[&Replacement]) -> Result<(), Refusal> {
    let mut kept = Vec::new();
    for r in sorted {
        for piece in &r.pieces {
            match piece {
                Piece::Kept(range) => {
                    if !r.range.contains_range(*range) {
                        return Err(refusal(
                            "the rewrite would keep code from outside what it replaces",
                        ));
                    }
                    if !range.is_empty() {
                        kept.push(*range);
                    }
                }
                Piece::Written(_) => {}
            }
        }
    }
    kept.sort_by_key(|range| (range.start(), range.end()));
    if kept
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if a.end() > b.start()))
    {
        return Err(refusal("the rewrite would keep the same code twice"));
    }
    Ok(())
}

/// Whether `text` with `edits` and with `bare` parses to the same node
/// kinds in preorder.
fn same_nodes(
    tree: &SyntaxTree,
    text: &str,
    edits: &[(TextRange, String)],
    bare: &[(TextRange, String)],
) -> bool {
    let (Some(with), Some(without)) = (applied(text, edits), applied(text, bare)) else {
        return false;
    };
    let with = cheby_syntax::parse(tree.file(), Arc::from(with.as_str()));
    let without = cheby_syntax::parse(tree.file(), Arc::from(without.as_str()));
    let kinds = |root: SyntaxNode<'_>| root.descendants().map(SyntaxNode::kind).collect::<Vec<_>>();
    with.errors().len() == without.errors().len()
        && kinds(with.tree().root()) == kinds(without.tree().root())
}

/// [`check_draft`]'s checks of `sorted`, replacements in the order of
/// their ranges that do not overlap, rendered as `rendered`.
fn check_rendered(
    tree: &SyntaxTree,
    text: &str,
    sorted: &[&Replacement],
    rendered: &[Rendered],
    shape: Shape,
) -> Result<Drafted, Refusal> {
    let edits: Vec<(TextRange, String)> = sorted
        .iter()
        .zip(rendered)
        .map(|(r, out)| (r.range, out.text.clone()))
        .collect();
    let Some(at) = edits.first().map(|(range, _)| range.start()) else {
        return Ok(Drafted::default());
    };
    let new = applied(text, &edits).ok_or_else(|| refusal("the rewrite leaves the text"))?;
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(new.as_str()));
    // The old text is parsed again only when the new one has an error.
    if !parsed.errors().is_empty() && parsed.errors().len() > counts(tree.file(), text).errors {
        return Err(refusal("the rewrite would add a syntax error"));
    }
    let whole = written(&edits).ok_or_else(|| refusal("the rewrite leaves the text"))?;
    let in_whole = parsed.errors().iter().any(|error| {
        error.primary_span().is_some_and(|span| {
            whole
                .iter()
                .any(|w| span.range.start() <= w.end() && w.start() <= span.range.end())
        })
    });
    if in_whole {
        return Err(refusal("the rewrite would write a syntax error"));
    }
    let root = parsed.tree().root();
    if !shaped(root, at, shape) {
        return Err(refusal("the rewritten code is not where it should be"));
    }
    for (r, place) in sorted.iter().zip(&whole) {
        let intended = intended_tokens(text, tree, r);
        let found = tokens_in(root, *place);
        if intended.is_none() || intended != found {
            return Err(refusal("the rewrite would change a token"));
        }
    }
    let (before, after) = (comment_texts(tree.root()), comment_texts(root));
    if before != after {
        return Err(refusal(if includes(&after, &before) {
            "the rewrite would write a comment"
        } else {
            DROPS_A_COMMENT
        }));
    }
    let mut moved = Vec::new();
    for (out, place) in rendered.iter().zip(&whole) {
        for w in &out.written {
            let start = place.start().checked_add(w.start());
            let end = place.start().checked_add(w.end());
            let (Some(start), Some(end)) = (start, end) else {
                return Err(refusal("the rewrite leaves the text"));
            };
            moved.push(TextRange::new(start, end));
        }
    }
    Ok(Drafted {
        edits,
        written: moved,
    })
}

/// The texts of the comment tokens under `root` (`comments`' kinds),
/// sorted.
fn comment_texts(root: SyntaxNode<'_>) -> Vec<&str> {
    let mut out: Vec<&str> = root
        .tokens()
        .filter(|t| matches!(t.kind(), K::COMMENT | K::DOC_COMMENT | K::MODULE_DOC))
        .map(SyntaxToken::text)
        .collect();
    out.sort_unstable();
    out
}

/// Whether the sorted `big` holds every item of the sorted `small`, as
/// many times as `small` does.
fn includes(big: &[&str], small: &[&str]) -> bool {
    let mut rest = big.iter();
    small
        .iter()
        .all(|item| rest.by_ref().any(|candidate| candidate == item))
}

/// A refusal that says `why`.
fn refusal(why: &str) -> Refusal {
    Refusal(why.to_owned())
}

/// Whether a token of `kind` takes part in the token check: no white
/// space, line break or comment.
pub(crate) const fn significant(kind: K) -> bool {
    !(kind.is_trivia() || matches!(kind, K::NEWLINE))
}

/// The tokens `r` should leave in its range, kinds and texts: the
/// original tokens of each kept slice, then those of each written piece
/// lexed alone, in piece order. `None` when a kept slice cuts a token
/// that is not trivia.
fn intended_tokens<'a>(
    text: &'a str,
    tree: &'a SyntaxTree,
    r: &'a Replacement,
) -> Option<Vec<(K, &'a str)>> {
    let mut out = Vec::new();
    for piece in &r.pieces {
        match piece {
            Piece::Kept(range) => out.extend(tokens_in(tree.root(), *range)?),
            Piece::Written(new) => {
                let lexed = cheby_syntax::lexer::lex(tree.file(), new);
                out.extend(
                    (0..lexed.len())
                        .filter(|&i| significant(lexed.kind(i)))
                        .map(|i| (lexed.kind(i), lexed.text(new, i))),
                );
            }
        }
    }
    // The kept slices are slices of `text`, the tree's text.
    (tree.text() == text).then_some(out)
}

/// The tokens of `root` in `range` that take part in the token check,
/// kinds and texts. `None` when one of them crosses an end of `range`.
fn tokens_in(root: SyntaxNode<'_>, range: TextRange) -> Option<Vec<(K, &str)>> {
    let mut out = Vec::new();
    if range.is_empty() {
        // An insertion: no token may hold the point inside it.
        let inside = root
            .token_at_offset(range.start())
            .is_some_and(|t| significant(t.kind()) && t.text_range().start() < range.start());
        return (!inside).then_some(out);
    }
    let mut at: Option<SyntaxToken<'_>> = root.token_at_offset(range.start());
    while let Some(token) = at {
        let place = token.text_range();
        if place.start() >= range.end() {
            break;
        }
        if significant(token.kind()) {
            if !range.contains_range(place) {
                return None;
            }
            out.push((token.kind(), token.text()));
        }
        at = token.next_token();
    }
    Some(out)
}

/// Whether `edits` applied to `text`, the text of `tree`, which has
/// no grammar error, leave more W0015 warnings than `text` has: D-1954's
/// count of nested calls, read from syntax validation itself, on the whole
/// file (D-2161). `true` when the edits cannot be applied or the result
/// has a grammar error, so a resolve that asks refuses.
pub(crate) fn adds_nested_calls(
    tree: &SyntaxTree,
    text: &str,
    edits: &[(TextRange, String)],
) -> bool {
    let Some(new) = applied(text, edits) else {
        return true;
    };
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(new.as_str()));
    if !parsed.errors().is_empty() {
        return true;
    }
    nested_calls(parsed.tree()) > nested_calls(tree)
}

/// The W0015 warnings of `tree`, a tree with no grammar error (D-1954).
pub(crate) fn nested_calls(tree: &SyntaxTree) -> usize {
    cheby_syntax::validate(tree)
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::NESTED_CALLS)
        .count()
}

#[cfg(test)]
#[path = "rewrite_tests.rs"]
mod tests;
