//! "Generate function `area`" (D-1426, D-2421): the function that a call
//! of a name nothing declares asks for, a quick fix of its E0042.
//!
//! It is offered on a lower-case name with no module, and on the name in
//! `shape::area` where `shape` is a module of the session, when the path is
//! called, `area(s, 2)`, or is a stage of a pipe, `s |> area` or
//! `s |> area(_, 2)`. The name must be free in the whole module it goes
//! into (E0044). Everything is read from facts and the tree at the
//! diagnostic's code and span, never from its message (D-1388).
//!
//! - **Parameters.** One for each argument, with the type the checker gave
//!   the argument. An argument whose type is unknown leaves nothing to
//!   write, so the fix is not offered. A parameter is named as the local or
//!   the field passed, else by its type, as a stub's is (`stubs`).
//! - **Result.** The type the call's place expects, else the one that the
//!   uses of the `let` it is bound to expect, else that of the other
//!   operand of its operator, else `Nil`.
//! - **Body.** `todo`, so the program checks and stops there when it runs.
//! - **Place.** After the item that holds the call, or at the end of the
//!   other module, package-visible as the use needs. In the call's own
//!   module it takes over the type parameters its types name, with their
//!   bounds, and is `priv` when a type is. For another module nothing is
//!   offered whose types name a type parameter or a `priv` type.
//!
//! A type that the module cannot write, or one whose import needs an alias
//! or closes a cycle, offers nothing (D-1678, D-1395, E0040). The edits
//! come on resolve, where the frame runs `verify` on them, so a client that
//! cannot resolve an edit gets no such fix (D-1753, D-1684).

use cheby_driver::analysis::codes;
use cheby_driver::analysis::{ModuleView, PlainDiagnostic, PlainEdit, TextRange, Ty, Vis};
use cheby_syntax::ast::{AstNode, AstToken, BinExpr, BinOp, LetStmt, PathNode};
use cheby_syntax::names::{NameCase, check_candidate};
use cheby_syntax::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxTree};

use super::actions::{Action, ActionId, ActionKind, DiagRef, FixCx, formatted};
use super::fill_arms::line_end;
use super::refactor::RefactorCx;
use super::refactor::flow::{BodyCx, UseSite, inside_parens, outside_parens};
use super::refactor::new_fn::{TypeWriter, type_params};
use super::stubs::{file_of, param_name, report_at};
use super::{Refusal, package_name, scope};

/// The fix's title for the function `name`.
pub(crate) fn title(name: &str) -> String {
    format!("Generate function `{name}`")
}

/// The fixes of the E0042s of `diagnostics`.
pub(crate) fn provide(
    cx: &FixCx<'_>,
    _range: TextRange,
    diagnostics: &[(usize, &PlainDiagnostic)],
) -> Vec<Action> {
    if !cx.resolve_edits || cx.view.is_broken() {
        return Vec::new();
    }
    diagnostics
        .iter()
        .filter_map(|&(index, diagnostic)| {
            let plan = plan(cx, diagnostic)?;
            Some(Action {
                title: title(&plan.name),
                kind: ActionKind::QuickFix,
                diagnostic: Some(DiagRef::Report(index)),
                preferred: false,
                removes: false,
                edit: None,
                data: Some(ActionId::GenerateFn {
                    module: plan.module,
                    name: plan.name,
                }),
                disabled: None,
                command: None,
            })
        })
        .collect()
}

/// The edits of the fix, found again from the report at `range`, formatted
/// when they are in another file (D-1735).
///
/// # Errors
///
/// A [`Refusal`] when the function is not asked for any more.
pub(crate) fn resolve(
    cx: &FixCx<'_>,
    range: TextRange,
    id: &ActionId,
) -> Result<Vec<PlainEdit>, Refusal> {
    let gone = || Refusal("the function cannot be generated here any more".to_owned());
    let ActionId::GenerateFn { module, name } = id else {
        return Err(gone());
    };
    report_at(cx, range)
        .into_iter()
        .filter_map(|(_, diagnostic)| plan(cx, diagnostic))
        .find(|plan| plan.module == *module && plan.name == *name)
        .map(|plan| plan.edits)
        .ok_or_else(gone)
}

/// A function to write.
struct Plan {
    /// The path of the module it goes into.
    module: String,
    /// Its name.
    name: String,
    /// The function, and the imports its types need.
    edits: Vec<PlainEdit>,
}

/// The function that `diagnostic`, an E0042, asks for (module doc).
fn plan(cx: &FixCx<'_>, diagnostic: &PlainDiagnostic) -> Option<Plan> {
    if diagnostic.code != codes::UNRESOLVED_NAME {
        return None;
    }
    let tree = cx.view.tree().filter(|tree| tree.text() == cx.text)?;
    let at = diagnostic.range?;
    let (name, expr, home) = called(cx, tree, at)?;
    let snapshot = &*cx.analyzed.snapshot;
    if !home.is_own()
        || check_candidate(&name, NameCase::Lower).is_err()
        || !scope::is_free_in_module(snapshot, home, &name)
    {
        return None;
    }
    let body = BodyCx::at(RefactorCx { fix: cx, tree }, at.start())?;
    let here = home.id() == cx.view.id();
    let (path, text, home_tree) = file_of(snapshot, home)?;
    let site = Site::of(expr)?;
    let end = if here {
        body.decl.text_range().end()
    } else {
        home_tree.root().children().last()?.text_range().end()
    };
    let end = line_end(text, end);
    let generics = body.sig().map(|sig| &sig.generics);
    let mut writer = TypeWriter::new(cx, home, generics);
    // A parameter with the function's own name would hide it (E0044).
    let mut taken = vec![name.clone()];
    let mut params = Vec::new();
    for arg in &site.args {
        let ty = body.ty(*arg).filter(|&ty| body.is_value_type(ty))?;
        let wanted = passed_name(&body, *arg).unwrap_or_else(|| param_name(snapshot, ty));
        let name = free_param(snapshot, home, &wanted, &taken)?;
        params.push(format!("{name}: {}", writer.write(ty)?));
        taken.push(name);
    }
    let ret = match result(&body, site.call) {
        Some(ty) if ty != Ty::NIL => format!(" -> {}", writer.write(ty)?),
        Some(_) | None => String::new(),
    };
    let used = body.params_in(writer.types());
    let (vis, type_params) = if here {
        let from = cx.view.interface()?.item(body.item)?.vis;
        // A public function's call needs no more than the package sees.
        (
            writer.visibility(from),
            type_params(cx.text, body.decl, generics, &used)?,
        )
    } else if used.is_empty() && writer.fits_package() {
        (writer.visibility(Vis::Package), String::new())
    } else {
        return None;
    };
    let mut edits: Vec<PlainEdit> = writer
        .imports()
        .iter()
        .map(|(range, line)| PlainEdit {
            path: path.to_path_buf(),
            range: *range,
            replacement: line.clone(),
        })
        .collect();
    edits.push(PlainEdit {
        path: path.to_path_buf(),
        range: TextRange::empty(end),
        replacement: format!(
            "\n\n{vis}fn {name}{type_params}({}){ret} {{\n  todo\n}}",
            params.join(", ")
        ),
    });
    if !here {
        let package = package_name(snapshot);
        edits = formatted(text, path, package.as_deref(), edits, false, cx.cancel);
    }
    Some(Plan {
        module: home.path()?.to_string(),
        name,
        edits,
    })
}

/// The unresolved name at `at`, the `PATH_EXPR` it ends, and the module it
/// is looked up in: the request's, or the session's own module that its
/// qualifier names.
fn called<'a>(
    cx: &FixCx<'a>,
    tree: &'a SyntaxTree,
    at: TextRange,
) -> Option<(String, SyntaxNode<'a>, ModuleView<'a>)> {
    let SyntaxElement::Token(token) = tree.root().covering_element(at)? else {
        return None;
    };
    if token.text_range() != at || token.kind() != K::LOWER_IDENT {
        return None;
    }
    let path = PathNode::cast(token.parent()?)?;
    let expr = path
        .syntax()
        .parent()
        .filter(|parent| parent.kind() == K::PATH_EXPR)?;
    let segments: Vec<_> = path.segments().map(AstToken::syntax).collect();
    let home = match segments.as_slice() {
        [name] if *name == token => cx.view,
        [qualifier, name] if *name == token => {
            let snapshot = &cx.analyzed.snapshot;
            let imports = cx.view.resolved()?.scope.import_names();
            let mut bound: Vec<_> = imports
                .modules
                .iter()
                .filter(|(_, name)| snapshot.globals().names.get(**name) == qualifier.text())
                .map(|(module, _)| *module)
                .collect();
            // The map's order cannot reach the answer: one module is kept,
            // and only when it is the only one bound to the name.
            bound.sort_unstable();
            let [module] = bound.as_slice() else {
                return None;
            };
            snapshot.module(*module)?
        }
        _ => return None,
    };
    Some((token.text().to_owned(), expr, home))
}

/// A call of an unresolved name.
struct Site<'a> {
    /// The expression that has the function's result: the call, or the pipe
    /// whose stage it is.
    call: SyntaxNode<'a>,
    /// The arguments, in the order of the parameters.
    args: Vec<SyntaxNode<'a>>,
}

impl<'a> Site<'a> {
    /// The call that the `PATH_EXPR` `callee` is the callee of. `None` for
    /// any other use, for a function capture, whose hole has no type of its
    /// own, and for the right side of a `use`, whose callback is written
    /// after it.
    fn of(callee: SyntaxNode<'a>) -> Option<Self> {
        let parent = callee.parent()?;
        if let Some(value) = piped_into(callee) {
            return Some(Self {
                call: parent,
                args: vec![inside_parens(value)],
            });
        }
        if parent.kind() != K::CALL_EXPR || parent.first_child() != Some(callee) {
            return None;
        }
        let written: Vec<SyntaxNode<'a>> = parent
            .first_child_of_kind(K::ARG_LIST)?
            .children()
            .collect();
        let value = piped_into(parent);
        if value.is_none()
            && (written.iter().any(|arg| arg.kind() == K::HOLE)
                || parent.parent().is_some_and(|p| p.kind() == K::USE_STMT))
        {
            return None;
        }
        let args = written
            .into_iter()
            .map(|arg| match value {
                Some(value) if arg.kind() == K::HOLE => inside_parens(value),
                Some(_) | None => inside_parens(arg),
            })
            .collect();
        Some(Self {
            call: if value.is_some() {
                parent.parent()?
            } else {
                parent
            },
            args,
        })
    }
}

/// The left side of the pipe whose right side `stage` is.
fn piped_into(stage: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    let pipe = BinExpr::cast(stage.parent()?).filter(|bin| bin.op() == Some(BinOp::Pipe))?;
    let value = pipe.lhs()?.syntax();
    (value != stage).then_some(value)
}

/// The type that the place of `call` asks of it (module doc).
fn result(body: &BodyCx<'_>, call: SyntaxNode<'_>) -> Option<Ty> {
    let known = |ty: &Ty| body.is_value_type(*ty);
    let expected = |node: SyntaxNode<'_>| body.facts.expr(node.id())?.expected.filter(known);
    if let Some(ty) = expected(call) {
        return Some(ty);
    }
    let outer = outside_parens(call);
    let parent = outer.parent()?;
    if let Some(stmt) = LetStmt::cast(parent) {
        let local = *body.res.bindings.get(&stmt.pattern()?.syntax().id())?;
        return body
            .uses(body.decl)
            .into_iter()
            .filter(|used| used.local == local && used.site == UseSite::Path)
            .find_map(|used| expected(used.node));
    }
    let bin = BinExpr::cast(parent).filter(|bin| bin.op() != Some(BinOp::Pipe))?;
    [bin.lhs()?, bin.rhs()?]
        .into_iter()
        .map(|side| inside_parens(side.syntax()))
        .filter(|side| *side != call)
        .find_map(|side| body.ty(side).filter(known))
}

/// The name of the local or the field that `arg` passes.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn passed_name(body: &BodyCx<'_>, arg: SyntaxNode<'_>) -> Option<String> {
    let name = match arg.kind() {
        K::PATH_EXPR => body.use_name(arg)?,
        K::FIELD_EXPR => arg
            .children_with_tokens()
            .filter_map(SyntaxElement::as_token)
            .filter(|token| token.kind() == K::LOWER_IDENT)
            .last()?
            .text(),
        _ => return None,
    };
    Some(name.trim_start_matches('_').to_owned()).filter(|name| !name.is_empty())
}

/// `wanted`, else it with a number, as the name of a parameter of a new
/// function of `home`: no name of the module's own scope has it (E0044),
/// and no name of `taken`.
fn free_param(
    snapshot: &cheby_driver::analysis::Snapshot,
    home: ModuleView<'_>,
    wanted: &str,
    taken: &[String],
) -> Option<String> {
    std::iter::once(wanted.to_owned())
        .chain(std::iter::once(format!("{wanted}_value")))
        .chain((2..1000).map(|n| format!("{wanted}_{n}")))
        .find(|name| {
            check_candidate(name, NameCase::Lower).is_ok()
                && !taken.contains(name)
                && !scope::is_module_name(snapshot, home, name)
        })
}

#[cfg(test)]
#[path = "generate_tests.rs"]
mod tests;
