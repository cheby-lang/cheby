//! "Inline `x`" (D-1426, D-2419), offered as `refactor.inline` on a
//! `let` of one name, up to its `=`, and on every use of the name: the
//! value stands where the name stood, and the `let` goes.
//!
//! It is offered only where nobody can tell the difference
//! ([`flow`](super::flow)):
//!
//! - A quiet value with one use may stand anywhere the use does.
//! - A short quiet value, a name, a field, a number or a plain string, may
//!   have several uses, each with a copy.
//! - Any other value needs its one use in the next statement, with nothing
//!   but quiet code evaluated before it there.
//!
//! The value must have the same type on its own as in any place, so an
//! empty list or a closure with a parameter of no written type stays, and
//! so does a `let` with a written type whose value reads a local that may
//! have its type from there ([`BodyCx::has_written_types`]). An
//! interpolation holds only a name and its fields, so it takes no other
//! value. A name that the value binds must be free at the use (D-051). The
//! value gets parentheses where its operator needs them, and a rewrite that
//! would nest calls more than three deep is not offered (D-2161).

use cheby_driver::analysis::{LocalId, LocalKind, TextRange, TextSize};
use cheby_syntax::ast::{AstNode, BinExpr, LetStmt};
use cheby_syntax::{SyntaxKind as K, SyntaxNode};

use super::flow::{
    Anchor, BodyCx, CALL_DEPTH, Use, UseSite, calls_above, calls_within, inside_parens, next_code,
    splits, takes_more,
};
use super::{Offer, RefactorCx, RefactorOp, gone, pointed, significant};
use crate::features::ide::Refusal;
use crate::features::ide::rewrite::{Piece, Replacement, drops_comment};

/// The title of `RefactorOp::InlineLet` for the local `name`.
pub(crate) fn title(name: &str) -> String {
    format!("Inline `{name}`")
}

/// The offer for the `let` or the use at `range`.
pub(super) fn offers(cx: &RefactorCx<'_>, range: TextRange) -> Vec<Offer> {
    found(*cx, range)
        .and_then(|stmt| {
            let plan = plan(*cx, stmt)?;
            Some(Offer {
                op: RefactorOp::InlineLet,
                at: stmt.text_range().start(),
                title: title(plan.name),
                drops_comment: plan.drops_comment,
            })
        })
        .into_iter()
        .collect()
}

/// The replacement that inlines the `let` at `at`.
///
/// # Errors
///
/// A [`Refusal`] when it is not offered there.
pub(super) fn write(cx: &RefactorCx<'_>, at: TextSize) -> Result<Vec<Replacement>, Refusal> {
    statement_at(*cx, at)
        .and_then(|stmt| plan(*cx, stmt))
        .map(|plan| vec![plan.replacement])
        .ok_or_else(gone)
}

/// The `let` that starts at `at`.
fn statement_at(cx: RefactorCx<'_>, at: TextSize) -> Option<SyntaxNode<'_>> {
    cx.tree
        .root()
        .token_at_offset(at)?
        .parent()
        .filter(|node| node.kind() == K::LET_STMT && node.text_range().start() == at)
}

/// The `let` that `range` points at: one whose keyword, name or `=` it
/// touches, or that of the local whose use it touches.
fn found(cx: RefactorCx<'_>, range: TextRange) -> Option<SyntaxNode<'_>> {
    pointed(cx.tree, range).into_iter().find_map(|token| {
        let node = token.parent()?;
        if let Some(stmt) = node
            .ancestors()
            .take(2)
            .find(|node| node.kind() == K::LET_STMT)
        {
            let is_head = stmt
                .first_token_of_kind(K::EQ)
                .is_some_and(|eq| token.text_range().end() <= eq.text_range().end());
            return is_head.then_some(stmt);
        }
        let body = BodyCx::at(cx, token.text_range().start())?;
        let used = node
            .ancestors()
            .take(3)
            .find_map(|node| body.use_at(node))
            .filter(|used| used.range.contains_range(token.text_range()))?;
        let decl = body.decl_of(used.local)?;
        if decl.kind != LocalKind::Let {
            return None;
        }
        cx.tree
            .root()
            .token_at_offset(decl.span.range.start())?
            .parent()?
            .parent()
            .filter(|node| node.kind() == K::LET_STMT)
    })
}

/// What inlining writes.
struct Plan<'a> {
    /// The inlined name.
    name: &'a str,
    /// The text from the `let` to the last use.
    replacement: Replacement,
    /// Whether it loses a comment (D-1401).
    drops_comment: bool,
}

/// Inlining `stmt`, a `let` (module doc).
fn plan<'a>(cx: RefactorCx<'a>, stmt: SyntaxNode<'a>) -> Option<Plan<'a>> {
    let body = BodyCx::at(cx, stmt.text_range().start())?;
    let written = LetStmt::cast(stmt).filter(|stmt| !stmt.is_assert())?;
    let pattern = written
        .pattern()
        .filter(|pattern| pattern.syntax().kind() == K::IDENT_PAT)?;
    let local = *body.res.bindings.get(&pattern.syntax().id())?;
    let value = written.value()?.syntax();
    let inner = inside_parens(value);
    let block = stmt.parent().filter(|parent| parent.kind() == K::BLOCK)?;
    let uses: Vec<Use<'a>> = body
        .uses(block)
        .into_iter()
        .filter(|used| used.local == local)
        .collect();
    let last = uses.last()?;
    if !body.is_value_type(body.ty(inner)?)
        || matches!(inner.kind(), K::TODO_EXPR | K::PANIC_EXPR)
        || body.needs_type(inner)
        || (written.ty().is_some() && !body.has_written_types(inner))
    {
        return None;
    }
    let quiet = body.quiet(inner);
    if uses.len() > 1 && !(quiet && is_short(inner)) {
        return None;
    }
    let moves_freely = |used: &Use<'a>| {
        quiet || body.anchor(used.node, false) == stmt.next_sibling().map(Anchor::Statement)
    };
    if !uses
        .iter()
        .all(|used| moves_freely(used) && takes(&body, used, inner, local))
    {
        return None;
    }
    let source = inner.text_range();
    let copies = uses.len() > 1;
    let mut pieces = Vec::new();
    let mut kept = Vec::new();
    let mut at = next_code(cx.tree, stmt.text_range().end());
    for used in &uses {
        let (head, tail) = match used.site {
            UseSite::Path if needs_parens(used.node, inner) => ("(", ")"),
            UseSite::Path | UseSite::Interpolation => ("", ""),
            UseSite::Pun => (": ", ""),
        };
        // A pun keeps its name, which is the field's.
        let until = match used.site {
            UseSite::Pun => used.range.end(),
            UseSite::Path | UseSite::Interpolation => used.range.start(),
        };
        let gap = TextRange::new(at, until);
        kept.push(gap);
        pieces.push(Piece::Kept(gap));
        if copies {
            let text = source.slice(cx.fix.text)?;
            pieces.push(Piece::Written(format!("{head}{text}{tail}")));
        } else {
            kept.push(source);
            pieces.push(Piece::Written(head.to_owned()));
            pieces.push(Piece::Kept(source));
            pieces.push(Piece::Written(tail.to_owned()));
        }
        at = used.range.end();
    }
    let range = TextRange::new(stmt.text_range().start(), last.range.end());
    Some(Plan {
        name: body.local_name(local)?,
        drops_comment: drops_comment(cx.tree, range, &kept),
        replacement: Replacement { range, pieces },
    })
}

/// Whether `value` is short enough to be written at every use: a name, a
/// field of one, a literal, or a string on one line.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn is_short(value: SyntaxNode<'_>) -> bool {
    match value.kind() {
        K::PATH_EXPR | K::LITERAL => true,
        K::STRING_LIT => !value.text().contains('\n'),
        K::PREFIX_EXPR => value.first_child().is_some_and(|n| n.kind() == K::LITERAL),
        K::FIELD_EXPR => is_names(value),
        _ => false,
    }
}

/// Whether `value` is a name or fields of one, on one line with no
/// comment.
fn is_names(value: SyntaxNode<'_>) -> bool {
    let mut at = value;
    while at.kind() == K::FIELD_EXPR
        && let Some(inner) = at.first_child()
    {
        at = inner;
    }
    at.kind() == K::PATH_EXPR && value.tokens().all(|token| significant(token.kind()))
}

/// Whether the use `used` of `local` can hold `value` instead.
fn takes(body: &BodyCx<'_>, used: &Use<'_>, value: SyntaxNode<'_>, local: LocalId) -> bool {
    match used.site {
        UseSite::Interpolation => {
            // An interpolation starts with a name with no module.
            let single = value
                .tokens()
                .all(|token| matches!(token.kind(), K::LOWER_IDENT | K::DOT));
            if !(single && is_names(value)) {
                return false;
            }
        }
        // The right side of a pipe or a `use` is called: a call there would
        // be one with an argument more.
        UseSite::Path if takes_more(used.node) && value.kind() != K::PATH_EXPR => return false,
        UseSite::Path | UseSite::Pun => {}
    }
    let levels = calls_within(value);
    if levels > 0 && calls_above(used.node).saturating_add(levels) > CALL_DEPTH {
        return false;
    }
    binds_free_names(body, value, used.range.start(), local)
}

/// Whether no name that `value` binds, such as a closure's parameter, is
/// one that is visible at `at` (E0044): `value` was written before the
/// names that follow the `let`.
fn binds_free_names(
    body: &BodyCx<'_>,
    value: SyntaxNode<'_>,
    at: TextSize,
    inlined: LocalId,
) -> bool {
    let range = value.text_range();
    let inside = |span: TextRange| range.contains_range(span);
    body.res
        .locals
        .iter()
        .filter(|decl| inside(decl.span.range))
        .all(|bound| {
            !body.res.locals.iter_enumerated().any(|(local, decl)| {
                local != inlined
                    && decl.name == bound.name
                    && !inside(decl.span.range)
                    && decl.visible_at(at)
            })
        })
}

/// Whether `value` needs parentheses where the name `used` stands.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn needs_parens(used: SyntaxNode<'_>, value: SyntaxNode<'_>) -> bool {
    let Some(parent) = used.parent() else {
        return false;
    };
    let in_argument = matches!(
        parent.kind(),
        K::ARG_LIST
            | K::PAREN_EXPR
            | K::TUPLE_EXPR
            | K::LIST_EXPR
            | K::FIELD_INIT
            | K::BLOCK
            | K::LET_STMT
            | K::SPREAD
    );
    if in_argument {
        // A line break that a bracket made harmless ends a statement here.
        return matches!(parent.kind(), K::FIELD_INIT | K::BLOCK | K::LET_STMT) && splits(value);
    }
    if splits(value) {
        return true;
    }
    match value.kind() {
        K::LITERAL
        | K::STRING_LIT
        | K::PATH_EXPR
        | K::TUPLE_EXPR
        | K::LIST_EXPR
        | K::CALL_EXPR
        | K::FIELD_EXPR => false,
        // A `{` after the subject of a `case` or a condition is the body's.
        K::RECORD_EXPR | K::CASE_EXPR | K::CLOSURE | K::BLOCK => {
            !matches!(parent.kind(), K::CASE_ARM | K::COND_ARM)
        }
        K::BIN_EXPR => {
            let (Some(own), Some(around)) = (
                BinExpr::cast(value).and_then(BinExpr::op),
                BinExpr::cast(parent).and_then(BinExpr::op),
            ) else {
                return matches!(parent.kind(), K::PREFIX_EXPR | K::FIELD_EXPR | K::CALL_EXPR);
            };
            let left = parent.first_child() == Some(used);
            let binds = own.precedence() > around.precedence()
                || (left && own.precedence() == around.precedence() && !own.is_comparison());
            !binds
        }
        _ => matches!(
            parent.kind(),
            K::BIN_EXPR | K::PREFIX_EXPR | K::FIELD_EXPR | K::CALL_EXPR
        ),
    }
}

#[cfg(test)]
#[path = "inline_tests.rs"]
mod tests;
