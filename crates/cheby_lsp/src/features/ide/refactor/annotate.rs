//! "Add the type `T`" and "Add the result type `T`" (D-1426, D-2406): the
//! inferred type written where the code leaves it out.
//!
//! **The type of a binding** goes after the pattern of a `let`, `let
//! assert` or `let guard`, of a `use` binder, which is a parameter of the
//! callback (spec §5.10), and of a parameter of a closure or a local
//! function: the local's type for a plain name, else the pattern's. It is
//! offered on the pattern, and on a statement's `let`. A `_`, a name that
//! starts with `_` and a value of type `Never` get nothing.
//!
//! **The result type** goes after the parameters of a closure or a local
//! function, ` -> T`, and is offered on its `fn`, its name and its
//! parentheses.
//!
//! Neither is offered where a type is written already, nor where the module
//! cannot write the inferred one as it stands: a type with an unknown part,
//! one of a module it does not import, or one that names a prelude type it
//! hides ([`Printer::type_source`], D-1384, D-1678). Both insert text and
//! replace nothing, so no comment can drop, and the frame's `verify`
//! refuses a type that would not check (D-1389). There is no rewrite that
//! takes a type away: it can change what the code means.

use cheby_driver::analysis::{
    BodyFacts, BodyRes, DefIndex, Generics, ItemSig, TextRange, TextSize, Ty, TyKind,
};
use cheby_syntax::ast::{AstNode, Pat};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use super::guard::cut;
use super::{Candidates, Offer, RefactorCx, RefactorOp, gone};
use crate::features::ide::cursor::is_significant;
use crate::features::ide::print::Printer;
use crate::features::ide::rewrite::{Piece, Replacement};
use crate::features::ide::{Refusal, scope};

/// The offers at `at`: the binding's, then the function's.
pub(crate) fn offers(cx: &RefactorCx<'_>, at: &Candidates<'_>) -> Vec<Offer> {
    let binding = at.binding.map(|node| (node, RefactorOp::AnnotateBinding));
    let function = at.function.map(|node| (node, RefactorOp::AnnotateResult));
    binding
        .into_iter()
        .chain(function)
        .filter_map(|(node, op)| {
            let plan = plan(cx, op, node)?;
            Some(Offer {
                op,
                at: node.text_range().start(),
                title: plan.title(),
                drops_comment: false,
            })
        })
        .collect()
}

/// The replacement of `op` at `node`, as [`offers`] found it.
///
/// # Errors
///
/// A [`Refusal`] when `op` is not one of this module's, or is no longer
/// offered at `node`.
pub(crate) fn write(
    cx: &RefactorCx<'_>,
    op: RefactorOp,
    node: SyntaxNode<'_>,
) -> Result<Vec<Replacement>, Refusal> {
    let plan = plan(cx, op, node).ok_or_else(gone)?;
    Ok(vec![Replacement {
        range: TextRange::empty(plan.at),
        pieces: vec![Piece::Written(format!("{}{}", plan.mark.text(), plan.ty))],
    }])
}

/// What a type is written after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    /// `: `, a binding's.
    Binding,
    /// ` -> `, a function's.
    Result,
}

impl Mark {
    /// The text before the type.
    const fn text(self) -> &'static str {
        match self {
            Self::Binding => ": ",
            Self::Result => " -> ",
        }
    }
}

/// A type to insert.
struct Plan {
    /// What it is the type of.
    mark: Mark,
    /// The type, as the module writes it.
    ty: String,
    /// Where it goes.
    at: TextSize,
}

impl Plan {
    /// The action's title, its type cut as the other titles cut code.
    fn title(&self) -> String {
        let ty = cut(&self.ty);
        match self.mark {
            Mark::Binding => format!("Add the type `{ty}`"),
            Mark::Result => format!("Add the result type `{ty}`"),
        }
    }
}

/// What `op` inserts at `node` (module doc).
fn plan(cx: &RefactorCx<'_>, op: RefactorOp, node: SyntaxNode<'_>) -> Option<Plan> {
    let body = Body::at(cx, node)?;
    let (mark, ty, after) = match op {
        RefactorOp::AnnotateBinding => {
            let pattern = unannotated(node)?;
            (Mark::Binding, body.pattern_type(cx, pattern)?, pattern)
        }
        RefactorOp::AnnotateResult => {
            if node.first_child_of_kind(K::RET_TYPE).is_some() {
                return None;
            }
            let params = node.first_child_of_kind(K::PARAM_LIST)?;
            (Mark::Result, body.result_type(cx, node)?, params)
        }
        RefactorOp::CallToPipe { .. }
        | RefactorOp::CallsToPipeline
        | RefactorOp::StageToCall { .. }
        | RefactorOp::PipelineToCalls
        | RefactorOp::UseToCallback
        | RefactorOp::CallbackToUse
        | RefactorOp::CaseToGuard
        | RefactorOp::GuardToCase
        | RefactorOp::CaseToSubjectless
        | RefactorOp::SubjectlessToCase
        | RefactorOp::ExtractLet { .. }
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet
        | RefactorOp::PromoteLocalFn => return None,
    };
    let source = Printer::new(&cx.fix.analyzed.snapshot, cx.fix.view)
        .type_source(ty, body.generics)
        .filter(|source| source.imports.is_empty())?;
    let at = after
        .tokens()
        .rev()
        .find(|token| is_significant(token.kind()))?
        .text_range()
        .end();
    Some(Plan {
        mark,
        ty: source.text,
        at,
    })
}

/// The pattern of `node`, a binding with no written type.
fn unannotated(node: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    let mut children = node.children();
    let pattern = children.find(|child| Pat::cast(*child).is_some())?;
    // The type follows its pattern at once, before a value.
    let typed = children
        .next()
        .is_some_and(|next| cheby_syntax::ast::Type::cast(next).is_some());
    (!typed).then_some(pattern)
}

/// The body that holds a construct: its names, its facts and the type
/// parameters in force.
struct Body<'a> {
    res: &'a BodyRes,
    facts: &'a BodyFacts,
    generics: Option<&'a Generics>,
}

impl<'a> Body<'a> {
    /// The body at `node`'s start, `None` without facts.
    fn at(cx: &RefactorCx<'a>, node: SyntaxNode<'_>) -> Option<Self> {
        let view = cx.fix.view;
        let item = scope::body_at(view, node.text_range().start())?;
        Some(Self {
            res: view.resolved()?.bodies.get(&item)?,
            facts: view.facts()?.body(item)?,
            generics: generics(cx, item),
        })
    }

    /// The type `pattern` binds (module doc).
    fn pattern_type(&self, cx: &RefactorCx<'_>, pattern: SyntaxNode<'_>) -> Option<Ty> {
        if pattern.kind() == K::WILDCARD_PAT {
            return None;
        }
        let ty = if pattern.kind() == K::IDENT_PAT {
            let &id = self.res.bindings.get(&pattern.id())?;
            let name = self.res.locals.get(id)?.name;
            let local = self.facts.locals.get(id)?;
            let names = &cx.fix.analyzed.snapshot.globals().names;
            if local.synthetic || names.get(name).starts_with('_') {
                return None;
            }
            local.ty
        } else {
            self.facts.pat(pattern.id())?
        };
        (ty != Ty::NEVER).then_some(ty)
    }

    /// The result type of `function`, a closure or a local function.
    fn result_type(&self, cx: &RefactorCx<'_>, function: SyntaxNode<'_>) -> Option<Ty> {
        let ty = if function.kind() == K::CLOSURE {
            self.facts.expr(function.id())?.ty
        } else {
            let &id = self.res.bindings.get(&function.id())?;
            self.facts.locals.get(id)?.ty
        };
        match cx.fix.analyzed.snapshot.globals().types.kind(ty) {
            TyKind::Fn { ret, .. } => Some(*ret),
            TyKind::Error
            | TyKind::Never
            | TyKind::Named { .. }
            | TyKind::Tuple(_)
            | TyKind::Param(_)
            | TyKind::Dyn { .. } => None,
        }
    }
}

/// The type parameters in force in the body of the module's `item`.
fn generics<'a>(cx: &RefactorCx<'a>, item: DefIndex) -> Option<&'a Generics> {
    let iface = cx
        .fix
        .analyzed
        .snapshot
        .interfaces()
        .get(cx.fix.view.id())?;
    match &iface.item(item)?.sig {
        ItemSig::Fn(f) => Some(&f.generics),
        ItemSig::Type(_)
        | ItemSig::Ctor(_)
        | ItemSig::Alias(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => None,
    }
}

/// Records in `found` the binding and the function not found yet whose own
/// token `token` is (module doc).
pub(super) fn own<'t>(token: SyntaxToken<'t>, found: &mut Candidates<'t>) {
    let Some(parent) = token.parent() else {
        return;
    };
    if found.binding.is_none() {
        found.binding = binding_of(token, parent);
    }
    if found.function.is_none() {
        found.function = function_of(token, parent);
    }
}

/// The statement, binder or parameter whose `let` is `token`, or whose
/// pattern holds it.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn binding_of<'t>(token: SyntaxToken<'t>, parent: SyntaxNode<'t>) -> Option<SyntaxNode<'t>> {
    if token.kind() == K::LET_KW {
        return Some(parent).filter(|p| matches!(p.kind(), K::LET_STMT | K::GUARD_STMT));
    }
    let pattern = parent
        .ancestors()
        .take_while(|node| Pat::cast(*node).is_some() || is_pattern_part(node.kind()))
        .last()
        .filter(|node| Pat::cast(*node).is_some())?;
    let owner = pattern.parent()?;
    let annotates = match owner.kind() {
        K::LET_STMT | K::GUARD_STMT | K::USE_BINDER => true,
        K::PARAM => owner
            .parent()
            .and_then(SyntaxNode::parent)
            .is_some_and(|function| is_local_function(function)),
        _ => false,
    };
    annotates.then_some(owner)
}

/// Whether a node of `kind` stands between a pattern and the pattern that
/// holds it, or is the path or the literal of one.
fn is_pattern_part(kind: K) -> bool {
    matches!(
        kind,
        K::PATH
            | K::POS_PAT_LIST
            | K::FIELD_PAT_LIST
            | K::FIELD_PAT
            | K::REST_PAT
            | K::LITERAL
            | K::STRING_LIT
    )
}

/// The closure or local function whose `fn`, name or parenthesis is
/// `token`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn function_of<'t>(token: SyntaxToken<'t>, parent: SyntaxNode<'t>) -> Option<SyntaxNode<'t>> {
    let function = match token.kind() {
        K::FN_KW | K::LOWER_IDENT => Some(parent),
        K::L_PAREN | K::R_PAREN if parent.kind() == K::PARAM_LIST => parent.parent(),
        _ => None,
    };
    function.filter(|&node| is_local_function(node))
}

/// Whether `node` is a closure or a local function, whose types may be left
/// out.
fn is_local_function(node: SyntaxNode<'_>) -> bool {
    matches!(node.kind(), K::CLOSURE | K::LOCAL_FN)
}

#[cfg(test)]
#[path = "annotate_tests.rs"]
mod tests;
