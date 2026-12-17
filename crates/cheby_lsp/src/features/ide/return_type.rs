//! "Change the return type to `T`" for E0047 (D-1426, D-2405): a function
//! whose result has another type than its signature says gets the type it
//! gives.
//!
//! The fix is offered on an E0047 at a value the function returns: the
//! last expression of its body, or of a block, a `case` arm or a guard's
//! `else` that ends there. The nearest function around the value decides,
//! a top-level one, a local one or a closure, the last two only with a
//! written result type, since without one the body already gives it.
//! Every other value the function returns must have the found type too, or
//! none, as `todo` has, so the fix never trades one E0047 of the body for
//! another. A body with a `use` is left out, since the rest of its block
//! returns from the callback.
//!
//! The type is written as the module names it (D-1384). Nothing is offered
//! when it needs an import, has an unknown part or names a hidden prelude
//! type (D-1678), for `main`, whose result is an entry point's (E0050), or
//! when the type is less visible than the function (E0074). Callers are not
//! looked at: the signature is what the user asks to change, and the
//! callers then show what it breaks.

use cheby_driver::analysis::{
    BodyFacts, DefId, Generics, ItemSig, ModuleView, Snapshot, TextRange, Ty, TyKind, Vis,
};
use cheby_syntax::ast::{AstNode, AstToken, CaseArm, CondArm, FnDecl};
use cheby_syntax::{SyntaxKind as K, SyntaxNode};

use super::print::Printer;
use super::scope;

/// A change of a signature's result type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    /// The type as the module writes it.
    pub ty: String,
    /// The replaced range: the written type, or the empty place after the
    /// parameters.
    pub range: TextRange,
    /// What replaces it.
    pub text: String,
}

/// The change for the E0047 at the range of `value`, whose found type is `found`
/// (module doc).
pub(crate) fn change(
    snapshot: &Snapshot,
    view: ModuleView<'_>,
    value: SyntaxNode<'_>,
    found: Ty,
) -> Option<Change> {
    // A name's `PATH` has the range of its `PATH_EXPR`, the expression.
    let value = value
        .ancestors()
        .take_while(|node| node.text_range() == value.text_range())
        .last()?;
    let function = returned_from(value)?;
    let item = scope::body_at(view, value.text_range().start())?;
    let facts = view.facts()?.body(item)?;
    let body = function.first_child_of_kind(K::BLOCK)?;
    let mut values = Vec::new();
    if !results(body, &mut values) || !values.iter().all(|&v| gives(facts, v, found)) {
        return None;
    }
    let iface = snapshot.interfaces().get(view.id())?.item(item)?;
    let generics: Option<&Generics> = match &iface.sig {
        ItemSig::Fn(sig) => Some(&sig.generics),
        ItemSig::Type(_)
        | ItemSig::Ctor(_)
        | ItemSig::Alias(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => None,
    };
    let top_level = function.kind() == K::FN_DECL;
    if top_level {
        let name = FnDecl::cast(function)?.name()?;
        if name.text() == "main" || hides_from(snapshot, iface.vis, found) {
            return None;
        }
    }
    let source = Printer::new(snapshot, view)
        .type_source(found, generics)
        .filter(|source| source.imports.is_empty())?;
    let (range, text) = match function.first_child_of_kind(K::RET_TYPE) {
        Some(written) => (written.children().next()?.text_range(), source.text.clone()),
        None if top_level => {
            let params = function.first_child_of_kind(K::PARAM_LIST)?;
            (
                TextRange::empty(params.text_range().end()),
                format!(" -> {}", source.text),
            )
        }
        None => return None,
    };
    Some(Change {
        ty: source.text,
        range,
        text,
    })
}

/// The function that returns `value`: an `FN_DECL`, a `LOCAL_FN` or a
/// `CLOSURE` whose body's value it is, through parentheses, blocks, `case`
/// arms and guards' `else` blocks.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn returned_from(value: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    let mut node = value;
    loop {
        let parent = node.parent()?;
        node = match parent.kind() {
            K::PAREN_EXPR => parent,
            K::CASE_ARM | K::COND_ARM if arm_value(parent) == Some(node) => parent
                .parent()?
                .parent()
                .filter(|c| c.kind() == K::CASE_EXPR)?,
            K::BLOCK if node.next_sibling().is_none() => parent,
            K::FN_DECL | K::LOCAL_FN | K::CLOSURE if node.kind() == K::BLOCK => {
                return Some(parent);
            }
            // The `else` block's value is that of the block around the
            // guard (§5.18.1).
            K::ELSE_CLAUSE => parent
                .parent()
                .filter(|guard| guard.kind() == K::GUARD_STMT)?
                .parent()
                .filter(|block| block.kind() == K::BLOCK)?,
            _ => return None,
        };
    }
}

/// The expression after an arm's `=>`.
fn arm_value(arm: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    match CaseArm::cast(arm) {
        Some(arm) => arm.body().map(AstNode::syntax),
        None => CondArm::cast(arm)?.body().map(AstNode::syntax),
    }
}

/// Adds to `out` every expression whose value `node`, a block or an
/// expression, may have. False when one is not an expression of the body
/// itself: a block that is empty, that ends in a statement or that holds a
/// `use`, whose rest returns from the callback.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn results<'t>(node: SyntaxNode<'t>, out: &mut Vec<SyntaxNode<'t>>) -> bool {
    match node.kind() {
        K::BLOCK => {
            let mut last = None;
            for stmt in node.children() {
                if stmt.kind() == K::USE_STMT {
                    return false;
                }
                if stmt.kind() == K::GUARD_STMT {
                    let other = stmt
                        .first_child_of_kind(K::ELSE_CLAUSE)
                        .and_then(|clause| clause.first_child_of_kind(K::BLOCK));
                    if !other.is_some_and(|block| results(block, out)) {
                        return false;
                    }
                }
                last = Some(stmt);
            }
            last.is_some_and(|stmt| results(stmt, out))
        }
        K::PAREN_EXPR => node.first_child().is_some_and(|inner| results(inner, out)),
        K::CASE_EXPR => {
            let arms = node
                .first_child_of_kind(K::CASE_BODY)
                .into_iter()
                .flat_map(SyntaxNode::children)
                .collect::<Vec<_>>();
            !arms.is_empty()
                && arms
                    .into_iter()
                    .all(|arm| arm_value(arm).is_some_and(|value| results(value, out)))
        }
        K::LET_STMT | K::GUARD_STMT | K::ASSERT_STMT | K::LOCAL_FN | K::ERROR => false,
        _ => {
            out.push(node);
            true
        }
    }
}

/// Whether `value` has the type `found`, or gives no value.
fn gives(facts: &BodyFacts, value: SyntaxNode<'_>, found: Ty) -> bool {
    matches!(value.kind(), K::TODO_EXPR | K::PANIC_EXPR)
        || facts
            .expr(value.id())
            .is_some_and(|fact| fact.ty == found || fact.ty == Ty::NEVER)
}

/// Whether `ty` names, at any depth, an item less visible than `vis`
/// (E0074).
fn hides_from(snapshot: &Snapshot, vis: Vis, ty: Ty) -> bool {
    let hidden = |def: DefId| {
        snapshot
            .interfaces()
            .get(def.module)
            .and_then(|iface| iface.item(def.index))
            .is_none_or(|item| item.vis < vis)
    };
    let any = |tys: &[Ty]| tys.iter().any(|&ty| hides_from(snapshot, vis, ty));
    match snapshot.globals().types.kind(ty) {
        TyKind::Error | TyKind::Never | TyKind::Param(_) => false,
        TyKind::Named { def, args } => hidden(*def) || any(args),
        TyKind::Dyn { iface, args } => hidden(*iface) || any(args),
        TyKind::Tuple(elems) => any(elems),
        TyKind::Fn { params, ret } => any(params) || hides_from(snapshot, vis, *ret),
    }
}
