//! "Extract to `let`" and "Extract to a function" (D-1426, D-2417,
//! D-2418), offered as `refactor.extract` on a selection.
//!
//! **What a selection picks.** White space and comments at its ends
//! aside, it covers exactly one expression, or the statements from one to
//! another of one block. An expression in parentheses is the same one with
//! and without them. A cursor picks nothing, and neither does a selection
//! that cuts an expression.
//!
//! **To `let`.** The expression moves to a `let` before the statement that
//! holds it, or at the start of the `case` arm's body that does, which
//! becomes a block, and its name stands in its place. It is offered only
//! where that changes nothing that can be seen ([`flow`](super::flow)):
//! the expression is quiet, or it is evaluated whenever the statement is
//! and nothing but quiet code comes before it. Its type is written when the
//! place gave it. It is not offered for a name, for the whole of a
//! statement, an arm's body or a `let` of one name, which have a name or
//! need none, or for what would lose a guaranteed tail call.
//!
//! **To a function.** A call of the new function stands where the code
//! stood, so the code runs where and when it did. The locals it reads are
//! the parameters, in the order it reads them first, the type parameters
//! its signature names come with their bounds, and the statements' own
//! names that the rest of the block reads come back as the result: one as
//! itself, several as a tuple. The function follows the item. Statements
//! that hold a `use` or a `guard`, which take the rest of their block,
//! are offered only up to the block's end. Nothing is offered that reads a
//! local function of the item, or that holds a call the compiler keeps off
//! the stack because it fills a constructor (spec §5.15.4).

use cheby_driver::analysis::{
    LocalId, LocalKind, ParamIdx, Res, TextRange, TextSize, Ty, TyKind, Vis,
};
use cheby_syntax::ast::{AstNode, LetStmt};
use cheby_syntax::names::to_snake_case;
use cheby_syntax::{SyntaxKind as K, SyntaxNode};

use super::flow::{
    Anchor, BodyCx, CALL_DEPTH, calls_above, calls_within, expr_at, inside_parens, outside_parens,
    splits, statements_at, takes_more, trimmed,
};
use super::new_fn::{TypeWriter, type_params};
use super::{Offer, RefactorCx, RefactorOp, gone, is_pipe, writes_prelude_ok};
use crate::features::ide::fill_arms::line_end;
use crate::features::ide::rewrite::{Piece, Replacement, drops_comment};
use crate::features::ide::{Refusal, scope};

/// The title of `RefactorOp::ExtractLet`.
pub(crate) const TO_LET: &str = "Extract to `let`";

/// The title of `RefactorOp::ExtractFunction`.
pub(crate) const TO_FUNCTION: &str = "Extract to a function";

/// The name of an extracted function, until it is renamed.
const EXTRACTED: &str = "extracted";

/// What an op writes.
struct Plan {
    /// The replacements.
    replacements: Vec<Replacement>,
    /// Whether they lose a comment (D-1401).
    drops_comment: bool,
}

/// The offers for the selection `range`.
pub(super) fn offers(cx: &RefactorCx<'_>, range: TextRange) -> Vec<Offer> {
    let Some(picked) = trimmed(cx.tree, range) else {
        return Vec::new();
    };
    let offer = |op, title: &str, plan: Plan| Offer {
        op,
        at: picked.start(),
        title: title.to_owned(),
        drops_comment: plan.drops_comment,
    };
    let end = picked.end();
    let to_let =
        to_let(*cx, picked).map(|plan| offer(RefactorOp::ExtractLet { end }, TO_LET, plan));
    let to_function = to_function(*cx, picked)
        .map(|plan| offer(RefactorOp::ExtractFunction { end }, TO_FUNCTION, plan));
    to_let.into_iter().chain(to_function).collect()
}

/// The replacements of "Extract to `let`" for the code at `picked`.
///
/// # Errors
///
/// A [`Refusal`] when it is not offered there.
pub(super) fn write_let(
    cx: &RefactorCx<'_>,
    picked: TextRange,
) -> Result<Vec<Replacement>, Refusal> {
    to_let(*cx, picked)
        .map(|plan| plan.replacements)
        .ok_or_else(gone)
}

/// The replacements of "Extract to a function" for the code at `picked`.
///
/// # Errors
///
/// A [`Refusal`] when it is not offered there.
pub(super) fn write_function(
    cx: &RefactorCx<'_>,
    picked: TextRange,
) -> Result<Vec<Replacement>, Refusal> {
    to_function(*cx, picked)
        .map(|plan| plan.replacements)
        .ok_or_else(gone)
}

/// An expression that can have a place of its own.
struct Picked<'a> {
    /// The expression with the parentheses around it.
    outer: SyntaxNode<'a>,
    /// The expression without them.
    value: SyntaxNode<'a>,
    /// Its type.
    ty: Ty,
}

/// The expression at `picked`, when it is a value of its own: no name, no
/// literal block, no `todo` or `panic`, no stage of a pipe, not the whole
/// condition of an `assert`, whose failure shows the parts of it, and not
/// a part of a `case` that fills a constructor on the stack's account.
fn value_at<'a>(body: &BodyCx<'a>, picked: TextRange) -> Option<Picked<'a>> {
    let found = expr_at(body.cx.tree, picked)?;
    let (outer, value) = (outside_parens(found), inside_parens(found));
    if matches!(
        value.kind(),
        K::PATH_EXPR | K::BLOCK | K::TODO_EXPR | K::PANIC_EXPR
    ) || takes_more(outer)
        || outer.parent()?.kind() == K::ASSERT_STMT
        || body.holds_cons_call(outer)
    {
        return None;
    }
    let ty = body.ty(value)?;
    body.is_value_type(ty)
        .then_some(Picked { outer, value, ty })
}

/// "Extract to `let`" at `picked` (module doc).
fn to_let(cx: RefactorCx<'_>, picked: TextRange) -> Option<Plan> {
    let body = BodyCx::at(cx, picked.start())?;
    let Picked { outer, value, ty } = value_at(&body, picked)?;
    let anchor = body.anchor(outer, body.quiet(value))?;
    let holder = anchor.node();
    if holder == outer || names_it_already(outer) {
        return None;
    }
    let snapshot = &*cx.fix.analyzed.snapshot;
    let name = scope::fresh(
        snapshot,
        cx.fix.view,
        outer.text_range().start(),
        &wanted_name(value),
        &[],
    )?;
    let annotation = if body.needs_type(value) {
        let mut writer = TypeWriter::new(cx.fix, cx.fix.view, body.sig().map(|sig| &sig.generics));
        let text = writer.write(ty)?;
        // A `let` is no reason to import a module.
        if !writer.imports().is_empty() {
            return None;
        }
        format!(": {text}")
    } else {
        String::new()
    };
    let held = holder.text_range();
    let place = outer.text_range();
    let before = TextRange::new(held.start(), place.start());
    let after = TextRange::new(place.end(), held.end());
    let (open, close, range, rest) = match anchor {
        Anchor::Statement(_) => ("", "", TextRange::new(held.start(), place.end()), None),
        Anchor::ArmBody(_) => ("{\n", "\n}", held, Some(after)),
    };
    let (left, right) = if splits(value) { ("(", ")") } else { ("", "") };
    let mut pieces = vec![
        Piece::Written(format!("{open}let {name}{annotation} = {left}")),
        Piece::Kept(value.text_range()),
        Piece::Written(format!("{right}\n")),
        Piece::Kept(before),
        Piece::Written(name),
    ];
    let mut kept = vec![value.text_range(), before];
    if let Some(rest) = rest {
        pieces.push(Piece::Kept(rest));
        pieces.push(Piece::Written(close.to_owned()));
        kept.push(rest);
    }
    Some(Plan {
        drops_comment: drops_comment(cx.tree, range, &kept),
        replacements: vec![Replacement { range, pieces }],
    })
}

/// Whether `outer` is the whole value of a `let` of one name.
fn names_it_already(outer: SyntaxNode<'_>) -> bool {
    outer
        .parent()
        .and_then(LetStmt::cast)
        .and_then(LetStmt::pattern)
        .is_some_and(|pattern| pattern.syntax().kind() == K::IDENT_PAT)
}

/// The name that says what `value` is: the function's that a call or a
/// pipeline's last stage calls, the field's, else `value`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn wanted_name(value: SyntaxNode<'_>) -> String {
    let source = match value.kind() {
        K::CALL_EXPR => value.first_child(),
        K::BIN_EXPR if is_pipe(value) => value.children().last().map(|stage| match stage.kind() {
            K::CALL_EXPR => stage.first_child().unwrap_or(stage),
            _ => stage,
        }),
        K::FIELD_EXPR => Some(value),
        _ => None,
    };
    source
        .filter(|node| matches!(node.kind(), K::PATH_EXPR | K::FIELD_EXPR))
        .and_then(|node| {
            node.children_with_tokens()
                .filter_map(cheby_syntax::SyntaxElement::as_token)
                .chain(
                    node.first_child_of_kind(K::PATH)
                        .into_iter()
                        .flat_map(SyntaxNode::tokens),
                )
                .filter(|token| matches!(token.kind(), K::LOWER_IDENT | K::UPPER_IDENT))
                .last()
        })
        .map_or_else(|| "value".to_owned(), |name| to_snake_case(name.text()))
}

/// The code a new function takes over.
struct Moved<'a> {
    /// What the call replaces.
    range: TextRange,
    /// What the body keeps.
    kept: TextRange,
    /// The expression, or the statements.
    nodes: Vec<SyntaxNode<'a>>,
    /// The names the rest of the block reads, with their types.
    back: Vec<(&'a str, Ty)>,
    /// The type of the function's result.
    ret: Ty,
    /// Whether the body ends with a value that the block threw away, so a
    /// `Nil` must follow it.
    ends_with_nil: bool,
}

/// "Extract to a function" at `picked` (module doc).
fn to_function(cx: RefactorCx<'_>, picked: TextRange) -> Option<Plan> {
    let body = BodyCx::at(cx, picked.start())?;
    // The body's own block: a signature holds no code to move.
    if !body
        .decl
        .first_child_of_kind(K::BLOCK)?
        .text_range()
        .contains_range(picked)
    {
        return None;
    }
    let moved = expression(&body, picked).or_else(|| statements(&body, picked))?;
    if moved.ends_with_nil && !writes_prelude_ok(cx.fix, picked.start(), &["Nil"]) {
        return None;
    }
    let generics = body.sig().map(|sig| &sig.generics);
    let mut writer = TypeWriter::new(cx.fix, cx.fix.view, generics);
    let mut params = Vec::new();
    let mut args = Vec::new();
    for local in body.read_from_outside(&moved.nodes, moved.kept) {
        let (name, ty) = parameter(&body, local)?;
        params.push(format!("{name}: {}", writer.write(ty)?));
        args.push(name);
    }
    let ret = if moved.ret == Ty::NIL {
        String::new()
    } else {
        format!(" -> {}", writer.write(moved.ret)?)
    };
    let used = body.params_in(writer.types());
    if moved
        .nodes
        .iter()
        .any(|&node| names_other_params(&body, node, &used))
    {
        return None;
    }
    let type_params = type_params(cx.fix.text, body.decl, generics, &used)?;
    let name = free_name(&cx)?;
    let vis = writer.visibility(visibility_of(&body)?);
    let call = format!("{name}({})", args.join(", "));
    let names: Vec<&str> = moved.back.iter().map(|&(name, _)| name).collect();
    let (call, result) = match names.as_slice() {
        [] if moved.ends_with_nil => (call, "\nNil".to_owned()),
        [] => (call, String::new()),
        [one] => (format!("let {one} = {call}"), format!("\n{one}")),
        several => {
            let tuple = format!("({})", several.join(", "));
            (format!("let {tuple} = {call}"), format!("\n{tuple}"))
        }
    };
    // A run of statements stood in a block, so only an expression can split.
    let (left, right) = match moved.nodes.as_slice() {
        &[value] if value.text_range() == moved.kept && splits(value) => ("(", ")"),
        _ => ("", ""),
    };
    let end = line_end(cx.fix.text, body.decl.text_range().end());
    let range = TextRange::new(moved.range.start(), end);
    let tail = TextRange::new(moved.range.end(), end);
    let mut replacements = writer.import_replacements();
    replacements.push(Replacement {
        range,
        pieces: vec![
            Piece::Written(call),
            Piece::Kept(tail),
            Piece::Written(format!(
                "\n\n{vis}fn {name}{type_params}({}){ret} {{\n{left}",
                params.join(", ")
            )),
            Piece::Kept(moved.kept),
            Piece::Written(format!("{right}{result}\n}}")),
        ],
    });
    Some(Plan {
        drops_comment: drops_comment(cx.tree, range, &[tail, moved.kept]),
        replacements,
    })
}

/// The expression at `picked` as code to move.
fn expression<'a>(body: &BodyCx<'a>, picked: TextRange) -> Option<Moved<'a>> {
    let Picked { outer, value, ty } = value_at(body, picked)?;
    let adds_a_level = calls_within(value) == 0 && calls_above(outer) >= CALL_DEPTH;
    if value.kind() == K::LITERAL || adds_a_level {
        return None;
    }
    Some(Moved {
        range: outer.text_range(),
        kept: value.text_range(),
        nodes: vec![value],
        back: Vec::new(),
        ret: ty,
        ends_with_nil: false,
    })
}

/// The statements at `picked` as code to move.
fn statements<'a>(body: &BodyCx<'a>, picked: TextRange) -> Option<Moved<'a>> {
    let (first, last) = statements_at(body.cx.tree, picked)?;
    let block = first.parent()?;
    let nodes: Vec<SyntaxNode<'a>> = std::iter::successors(Some(first), |node| {
        (*node != last).then(|| node.next_sibling()).flatten()
    })
    .collect();
    let takes_the_rest = nodes
        .iter()
        .any(|node| matches!(node.kind(), K::USE_STMT | K::GUARD_STMT));
    let to_the_end = last.next_sibling().is_none();
    if (takes_the_rest && !to_the_end) || nodes.iter().any(|&node| body.holds_cons_call(node)) {
        return None;
    }
    // An expression that gives the block its value, or one thrown away.
    let value = is_expression(last).then(|| body.ty(last)).flatten();
    let mut moved = Moved {
        range: picked,
        kept: picked,
        nodes,
        back: Vec::new(),
        ret: Ty::NIL,
        ends_with_nil: false,
    };
    if to_the_end {
        moved.ret = if takes_the_rest {
            body.block_type(block)?
        } else if is_expression(last) {
            value?
        } else {
            Ty::NIL
        };
        return body.is_value_type(moved.ret).then_some(moved);
    }
    if is_expression(last) && !body.is_value_type(value?) {
        return None;
    }
    moved.back = read_after(body, picked, block)?;
    let types: Vec<Ty> = moved.back.iter().map(|&(_, ty)| ty).collect();
    moved.ret = match types.as_slice() {
        [] => {
            moved.ends_with_nil = value.is_some_and(|ty| ty != Ty::NIL);
            Ty::NIL
        }
        &[one] => one,
        several => body
            .cx
            .fix
            .analyzed
            .snapshot
            .globals()
            .types
            .intern(TyKind::Tuple(several.into())),
    };
    Some(moved)
}

/// Whether the statement `node` is an expression.
fn is_expression(node: SyntaxNode<'_>) -> bool {
    !matches!(
        node.kind(),
        K::LET_STMT | K::USE_STMT | K::ASSERT_STMT | K::GUARD_STMT | K::LOCAL_FN
    )
}

/// The names declared in `picked` that `block` reads after it, in the
/// order they are declared. `None` when one is a local function, which
/// reads the locals around it, or has no type to write.
fn read_after<'a>(
    body: &BodyCx<'a>,
    picked: TextRange,
    block: SyntaxNode<'a>,
) -> Option<Vec<(&'a str, Ty)>> {
    let mut found: Vec<(TextSize, LocalId)> = Vec::new();
    for used in body.uses(block) {
        let declared = body.decl_of(used.local)?.span.range;
        if used.range.start() >= picked.end()
            && picked.contains_range(declared)
            && !found.iter().any(|&(_, local)| local == used.local)
        {
            found.push((declared.start(), used.local));
        }
    }
    found.sort_unstable_by_key(|&(at, _)| at);
    found
        .into_iter()
        .map(|(_, local)| parameter(body, local))
        .collect()
}

/// The name and the type of `local`, as a parameter or a result. `None`
/// for a local function, and for a type that cannot be written.
pub(super) fn parameter<'a>(body: &BodyCx<'a>, local: LocalId) -> Option<(&'a str, Ty)> {
    if body.decl_of(local)?.kind == LocalKind::LocalFn {
        return None;
    }
    Some((body.local_name(local)?, body.local_ty(local)?))
}

/// Whether `node` names a type parameter outside `used`, in a type it
/// writes or in the type of a part of it: the call of a function with
/// `used` alone could not say which type it is.
pub(super) fn names_other_params(
    body: &BodyCx<'_>,
    node: SyntaxNode<'_>,
    used: &[ParamIdx],
) -> bool {
    node.descendants().any(|part| {
        let named = match body.res.paths.get(&part.id()) {
            Some(Res::TyParam(param)) => !used.contains(param),
            Some(Res::Local(_) | Res::Def(_) | Res::Module(_) | Res::SelfTy | Res::Err) | None => {
                false
            }
        };
        named
            || body
                .ty(part)
                .is_some_and(|ty| body.params_in(&[ty]).iter().any(|p| !used.contains(p)))
    })
}

/// `extracted`, else `extracted_2` and so on, the first that is free in
/// the whole module.
fn free_name(cx: &RefactorCx<'_>) -> Option<String> {
    let free =
        |name: &String| scope::is_free_in_module(&cx.fix.analyzed.snapshot, cx.fix.view, name);
    std::iter::once(EXTRACTED.to_owned())
        .chain((2..1000).map(|n| format!("{EXTRACTED}_{n}")))
        .find(free)
}

/// The visibility of the item the body is of.
pub(super) fn visibility_of(body: &BodyCx<'_>) -> Option<Vis> {
    Some(body.cx.fix.view.interface()?.item(body.item)?.vis)
}

#[cfg(test)]
#[path = "extract_tests.rs"]
mod tests;
