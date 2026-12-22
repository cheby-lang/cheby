//! W0002: unused local bindings and parameters (§13.8, D-080).
//!
//! Every local the resolver records counts: parameters of the item,
//! `let` and `let assert` bindings, bindings in `case` arms, `use`
//! binders, closure and local-function parameters, and local functions.
//! A local is used when a path or a name of the body resolves to it. A
//! local function's uses inside its own body (THIR's `SelfRef`, D-110) do
//! not count, so a local function that only calls itself is unused
//! (D-516). A name that starts with `_` is never reported (§2.3). Functions without a body have no locals,
//! and the parameters of the body of an `@external` function's clauses are
//! not reported, nor those of an interface function's checks (D-2861).
//! The parameters of a function, local function or closure whose body is
//! one `todo` expression are not reported: nothing is written yet that
//! could use them, and W0009 reports the `todo` (D-2190).

use cheby_diag::{Diagnostic, TextRange, codes};
use cheby_iface::{DefIndex, DefKind, Ice, PackageId};
use cheby_resolve::{BodyRes, LocalId, LocalKind, Res};
use cheby_syntax::ast::{AstNode, InterfaceFn, Item};
use cheby_syntax::{SyntaxKind, SyntaxNode};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::TypesInput;

/// The W0002 warnings of every body of the module, by item, then by the
/// locals' order.
///
/// # Errors
///
/// An [`Ice`] when a recorded node is missing from the tree.
pub(super) fn unused_locals(input: &TypesInput<'_>) -> Result<Vec<Diagnostic>, Ice> {
    let mut bodies: Vec<(&DefIndex, &BodyRes)> = input.resolved.bodies.iter().collect();
    bodies.sort_by_key(|&(index, _)| *index);
    let mut out = Vec::new();
    // The two checks of an interface function share one body (D-2861).
    let mut interface_fns = FxHashSet::default();
    for (&index, body) in bodies {
        // The tests of a std module are not part of user builds (they are
        // checked when std itself is tested), so they warn only then.
        let is_test = input
            .resolved
            .item(index)
            .is_some_and(|item| item.kind == DefKind::Test);
        if is_test && input.package == PackageId::STD {
            continue;
        }
        // A function without a body, an `@external` one, has a body of its
        // clauses and refined aliases (D-2622, D-2769), and its parameters
        // are the foreign code's: none is unused for want of a clause.
        let foreign = input
            .resolved
            .item(index)
            .and_then(|item| input.tree.node(item.node))
            .and_then(Item::cast)
            .is_some_and(|item| matches!(item, Item::Fn(f) if f.body().is_none()));
        // An interface function's checks: its parameters are those of the
        // functions that satisfy it, so none is unused for want of a clause.
        let interface_fn = input.resolved.item(index).filter(|item| {
            input
                .tree
                .node(item.node)
                .is_some_and(|node| InterfaceFn::can_cast(node.kind()))
        });
        if let Some(item) = interface_fn
            && !interface_fns.insert(item.node)
        {
            continue;
        }
        body_warnings(input, body, foreign || interface_fn.is_some(), &mut out)?;
    }
    Ok(out)
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
#[expect(clippy::iter_over_hash_type, reason = "the loop fills a map and a set")]
fn body_warnings(
    input: &TypesInput<'_>,
    body: &BodyRes,
    foreign: bool,
    out: &mut Vec<Diagnostic>,
) -> Result<(), Ice> {
    // Where each use is, by local.
    let mut found: FxHashMap<LocalId, Vec<TextRange>> = FxHashMap::default();
    for (&node, &res) in body.paths.iter().chain(&body.names) {
        if let Res::Local(local) = res {
            let range = input
                .tree
                .node(node)
                .ok_or_else(|| Ice::new("a resolved path is not in the tree"))?
                .text_range();
            found.entry(local).or_default().push(range);
        }
    }
    // The declaration of each local function, punned field patterns, and
    // the parameters of a function whose body is only `todo` (D-2190).
    let mut local_fns: FxHashMap<LocalId, TextRange> = FxHashMap::default();
    let mut punned: FxHashSet<LocalId> = FxHashSet::default();
    let mut unwritten: FxHashSet<LocalId> = FxHashSet::default();
    for (&node, &local) in &body.bindings {
        let node = input
            .tree
            .node(node)
            .ok_or_else(|| Ice::new("a binding is not in the tree"))?;
        match node.kind() {
            SyntaxKind::LOCAL_FN => {
                local_fns.insert(local, node.text_range());
            }
            SyntaxKind::FIELD_PAT => {
                punned.insert(local);
            }
            _ => {}
        }
        let param = body
            .locals
            .get(local)
            .is_some_and(|decl| matches!(decl.kind, LocalKind::Param | LocalKind::ClosureParam));
        if param && owner_is_only_todo(node) {
            unwritten.insert(local);
        }
    }
    for (local, decl) in body.locals.iter_enumerated() {
        let name = input.globals.names.get(decl.name);
        if name.starts_with('_') {
            continue;
        }
        if unwritten.contains(&local) || (foreign && decl.kind == LocalKind::Param) {
            continue;
        }
        let own_body = local_fns.get(&local);
        let used = found.get(&local).is_some_and(|ranges| {
            ranges
                .iter()
                .any(|&range| own_body.is_none_or(|body| !body.contains_range(range)))
        });
        if used {
            continue;
        }
        let what = match decl.kind {
            LocalKind::Param | LocalKind::ClosureParam => "parameter",
            LocalKind::LocalFn => "local function",
            LocalKind::Let | LocalKind::CaseArm | LocalKind::UseBinder => "binding",
        };
        let label = if own_body.is_some() && found.contains_key(&local) {
            "used only inside its own body"
        } else {
            "never used"
        };
        let diag = Diagnostic::new(codes::UNUSED_BINDING, format!("unused {what} `{name}`"))
            .with_primary(decl.span, label);
        let diag = if punned.contains(&local) {
            diag.with_suggestion(
                format!("if this is intentional, ignore the field: `{name}: _`"),
                decl.span,
                format!("{name}: _"),
            )
        } else {
            diag.with_suggestion(
                format!("if this is intentional, start the name with an underscore: `_{name}`"),
                decl.span,
                format!("_{name}"),
            )
        };
        out.push(diag);
    }
    Ok(())
}

/// Whether the function, local function or closure whose parameter binds
/// at `node` has a body of one `todo` expression, with or without `as`:
/// a body not written yet, which W0009 reports (D-2190).
fn owner_is_only_todo(node: SyntaxNode<'_>) -> bool {
    let Some(owner) = node.ancestors().find(|n| {
        matches!(
            n.kind(),
            SyntaxKind::FN_DECL | SyntaxKind::LOCAL_FN | SyntaxKind::CLOSURE
        )
    }) else {
        return false;
    };
    let Some(block) = owner.first_child_of_kind(SyntaxKind::BLOCK) else {
        return false;
    };
    let mut entries = block.children();
    matches!(
        (entries.next().map(SyntaxNode::kind), entries.next()),
        (Some(SyntaxKind::TODO_EXPR), None)
    )
}
