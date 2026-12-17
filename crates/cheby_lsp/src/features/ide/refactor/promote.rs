//! "Move `step` to the module" (D-1426, D-2420), offered as
//! `refactor.extract` on the `fn` or the name of a local function: it
//! becomes a function of the module, after the item that holds it.
//!
//! The locals it reads from around it become its first parameters, in the
//! order it reads them first, and every call passes them first, its own
//! recursive ones too. A stage of a pipe or the right side of a `use` that
//! is its bare name becomes a call that passes them. With such locals, a
//! use as any other value has no call to pass them at, so nothing is
//! offered. They are names, whose values never change, so passing them at
//! each call changes neither what is evaluated nor its order (D-498).
//!
//! Every parameter is a plain name, as a module function's must be (D-242),
//! with the type the checker found when none is written. The name stays
//! when nothing else in the module has it. Otherwise it is the item's name
//! and its own, `total_step`, and the uses are renamed. A comment on the
//! lines right above the function goes with it.

use cheby_driver::analysis::{LocalId, TextRange, TextSize, Ty, TyKind};
use cheby_syntax::ast::{self, AstNode, AstToken, LocalFn};
use cheby_syntax::names::{NameCase, check_candidate};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use super::extract::{names_other_params, parameter, visibility_of};
use super::flow::{BodyCx, Use, UseSite, next_code, takes_more};
use super::new_fn::{TypeWriter, type_params};
use super::{Offer, RefactorCx, RefactorOp, gone, pointed};
use crate::features::ide::fill_arms::line_end;
use crate::features::ide::rewrite::{Piece, Replacement, drops_comment};
use crate::features::ide::{Refusal, scope};

/// The title of `RefactorOp::PromoteLocalFn` for the function `name`.
pub(crate) fn title(name: &str) -> String {
    format!("Move `{name}` to the module")
}

/// The offer for the local function whose `fn` or name `range` touches.
pub(super) fn offers(cx: &RefactorCx<'_>, range: TextRange) -> Vec<Offer> {
    let function = pointed(cx.tree, range).into_iter().find_map(|token| {
        let node = token
            .parent()?
            .ancestors()
            .take(2)
            .find(|node| node.kind() == K::LOCAL_FN)?;
        let params = node.first_child_of_kind(K::PARAM_LIST)?;
        (token.text_range().end() <= params.text_range().start()).then_some(node)
    });
    function
        .and_then(|node| {
            let plan = plan(*cx, node)?;
            Some(Offer {
                op: RefactorOp::PromoteLocalFn,
                at: node.text_range().start(),
                title: title(plan.name),
                drops_comment: plan.drops_comment,
            })
        })
        .into_iter()
        .collect()
}

/// The replacements that move the local function at `at`.
///
/// # Errors
///
/// A [`Refusal`] when it is not offered there.
pub(super) fn write(cx: &RefactorCx<'_>, at: TextSize) -> Result<Vec<Replacement>, Refusal> {
    cx.tree
        .root()
        .token_at_offset(at)
        .and_then(SyntaxToken::parent)
        .filter(|node| node.kind() == K::LOCAL_FN && node.text_range().start() == at)
        .and_then(|node| plan(*cx, node))
        .map(|plan| plan.replacements)
        .ok_or_else(gone)
}

/// What moving a local function writes.
struct Plan<'a> {
    /// Its name.
    name: &'a str,
    /// The replacements.
    replacements: Vec<Replacement>,
    /// Whether they lose a comment (D-1401).
    drops_comment: bool,
}

/// Moving `node`, a local function (module doc).
fn plan<'a>(cx: RefactorCx<'a>, node: SyntaxNode<'a>) -> Option<Plan<'a>> {
    let body = BodyCx::at(cx, node.text_range().start())?;
    let function = LocalFn::cast(node)?;
    let old = function.name()?;
    let block = function.body()?.syntax();
    let local = *body.res.bindings.get(&node.id())?;
    let uses: Vec<Use<'a>> = body
        .uses(body.decl)
        .into_iter()
        .filter(|used| used.local == local)
        .collect();
    // One that nothing calls would be unused in the module too.
    let place = node.text_range();
    if uses.iter().all(|used| place.contains_range(used.range)) {
        return None;
    }
    let generics = body.sig().map(|sig| &sig.generics);
    let mut writer = TypeWriter::new(cx.fix, cx.fix.view, generics);
    let captures: Vec<(&str, Ty)> = body
        .read_from_outside(&[node], place)
        .into_iter()
        .map(|local| parameter(&body, local))
        .collect::<Option<_>>()?;
    let mut params = Vec::new();
    for &(name, ty) in &captures {
        params.push(format!("{name}: {}", writer.write(ty)?));
    }
    let ret = own_signature(&body, function, local, &mut writer, &mut params)?;
    let named = body.params_in(writer.types());
    if names_other_params(&body, node, &named) {
        return None;
    }
    let type_params = type_params(cx.fix.text, body.decl, generics, &named)?;
    let name = new_name(&body, local, old.text())?;
    let passed: Vec<&str> = captures.iter().map(|&(name, _)| name).collect();
    let edits = uses
        .iter()
        .map(|used| at_use(used, &passed, (name != old.text()).then_some(&name)))
        .collect::<Option<Vec<_>>>()?
        .concat();
    let vis = writer.visibility(visibility_of(&body)?);
    let lead = comment_above(node);
    let start = lead.unwrap_or(place).start();
    let end = line_end(cx.fix.text, body.decl.text_range().end());
    let tail = TextRange::new(next_code(cx.tree, place.end()), end);
    let range = TextRange::new(start, end);
    let mut pieces = Vec::new();
    let mut kept: Vec<TextRange> = Vec::new();
    keep(tail, &edits, &mut pieces, &mut kept);
    pieces.push(Piece::Written("\n\n".to_owned()));
    if let Some(lead) = lead {
        kept.push(lead);
        pieces.push(Piece::Kept(lead));
        pieces.push(Piece::Written("\n".to_owned()));
    }
    pieces.push(Piece::Written(format!(
        "{vis}fn {name}{type_params}({}){ret} ",
        params.join(", ")
    )));
    keep(block.text_range(), &edits, &mut pieces, &mut kept);
    let mut replacements = writer.import_replacements();
    replacements.push(Replacement { range, pieces });
    Some(Plan {
        name: cx.fix.text.get(
            usize::try_from(old.syntax().text_range().start()).ok()?
                ..usize::try_from(old.syntax().text_range().end()).ok()?,
        )?,
        replacements,
        drops_comment: drops_comment(cx.tree, range, &kept),
    })
}

/// Adds to `params` the parameters that `function`, the local `local`, is
/// written with, and gives its result as code. `None` when a parameter is
/// a pattern or a type is unknown.
fn own_signature(
    body: &BodyCx<'_>,
    function: LocalFn<'_>,
    local: LocalId,
    writer: &mut TypeWriter<'_>,
    params: &mut Vec<String>,
) -> Option<String> {
    let ty = body.facts.locals.get(local)?.ty;
    let TyKind::Fn {
        params: param_tys,
        ret,
    } = body.kind_of(ty)
    else {
        return None;
    };
    if !body.is_value_type(ty) {
        return None;
    }
    let mut type_text = |written: Option<ast::Type<'_>>, ty: Ty| match written {
        Some(written) => {
            writer.note(ty);
            written
                .syntax()
                .text_range()
                .slice(body.text())
                .map(str::to_owned)
        }
        None => writer.write(ty),
    };
    for (param, &ty) in function.params().zip(param_tys) {
        let pattern = param.syntax().first_child()?;
        if pattern.kind() != K::IDENT_PAT {
            return None;
        }
        let written = param.ty();
        params.push(format!("{}: {}", pattern.text(), type_text(written, ty)?));
    }
    if *ret == Ty::NIL {
        return Some(String::new());
    }
    let written = function.ret_type().and_then(ast::RetType::ty);
    Some(format!(" -> {}", type_text(written, *ret)?))
}

/// The name of the new function: `old` when no item, import or other
/// local of the module has it, else the item's name and `old`, else
/// `old` with a number.
fn new_name(body: &BodyCx<'_>, local: LocalId, old: &str) -> Option<String> {
    let (snapshot, view) = (&*body.cx.fix.analyzed.snapshot, body.cx.fix.view);
    if scope::is_free_besides(snapshot, view, old, body.item, local) {
        return Some(old.to_owned());
    }
    let item = view.interface()?.item(body.item)?;
    let long = body
        .sig()
        .map(|_| format!("{}_{old}", snapshot.globals().names.get(item.name)));
    long.into_iter()
        .chain((2..1000).map(|n| format!("{old}_{n}")))
        .find(|name| {
            check_candidate(name, NameCase::Lower).is_ok()
                && scope::is_free_in_module(snapshot, view, name)
        })
}

/// The edits at one use of the function: `name`, its new name, if any, and
/// `passed`, the locals its calls pass first, each as a range and what
/// replaces it. `None` when there is no call to pass them at.
fn at_use(
    used: &Use<'_>,
    passed: &[&str],
    name: Option<&String>,
) -> Option<Vec<(TextRange, String)>> {
    let renamed = name.map(|name| (used.range, name.clone()));
    if used.site != UseSite::Path {
        // `P { step }` names the field too.
        return (passed.is_empty() && renamed.is_none()).then(Vec::new);
    }
    let mut edits: Vec<_> = renamed.into_iter().collect();
    if passed.is_empty() {
        return Some(edits);
    }
    let parent = used.node.parent()?;
    let passed = passed.join(", ");
    if parent.kind() == K::CALL_EXPR && parent.first_child() == Some(used.node) {
        let list = parent.first_child_of_kind(K::ARG_LIST)?;
        let open = list.first_token_of_kind(K::L_PAREN)?.text_range().end();
        let comma = if list.first_child().is_some() {
            ", "
        } else {
            ""
        };
        edits.push((TextRange::empty(open), format!("{passed}{comma}")));
    } else if takes_more(used.node) {
        let call = if parent.kind() == K::USE_STMT {
            format!("({passed})")
        } else {
            format!("({passed}, _)")
        };
        edits.push((TextRange::empty(used.range.end()), call));
    } else {
        return None;
    }
    Some(edits)
}

/// Keeps `range` with those of `edits` that lie in it.
fn keep(
    range: TextRange,
    edits: &[(TextRange, String)],
    pieces: &mut Vec<Piece>,
    kept: &mut Vec<TextRange>,
) {
    let mut at = range.start();
    for (place, text) in edits {
        if !range.contains_range(*place) {
            continue;
        }
        let gap = TextRange::new(at, place.start());
        kept.push(gap);
        pieces.push(Piece::Kept(gap));
        pieces.push(Piece::Written(text.clone()));
        at = place.end();
    }
    let gap = TextRange::new(at, range.end());
    kept.push(gap);
    pieces.push(Piece::Kept(gap));
}

/// The comment lines right above `node`, with no blank line between, from
/// the first `//` to the end of the last line.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn comment_above(node: SyntaxNode<'_>) -> Option<TextRange> {
    let mut found: Option<TextRange> = None;
    let mut breaks = 0_usize;
    let mut at = node.first_token()?.prev_token();
    while let Some(token) = at {
        let place = token.text_range();
        match token.kind() {
            K::WHITESPACE => {}
            K::NEWLINE => {
                breaks = breaks.saturating_add(token.text().matches('\n').count());
                if breaks > 1 {
                    break;
                }
            }
            // One that follows code on its line belongs to that code.
            K::COMMENT if breaks == 1 && starts_line(token) => {
                let last = found.unwrap_or(place);
                found = Some(TextRange::new(place.start(), last.end()));
                breaks = 0;
            }
            _ => break,
        }
        at = token.prev_token();
    }
    found
}

/// Whether only white space stands before `token` on its line.
fn starts_line(token: SyntaxToken<'_>) -> bool {
    let mut at = token.prev_token();
    while let Some(before) = at.filter(|t| t.kind() == K::WHITESPACE) {
        at = before.prev_token();
    }
    at.is_none_or(|before| before.kind() == K::NEWLINE)
}

#[cfg(test)]
#[path = "promote_tests.rs"]
mod tests;
