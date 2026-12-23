//! Which names of a body hold a smaller part of a parameter (§13.14.4, D-2351,
//! D-2889, D-3032).
//!
//! A part is what a pattern takes out of a list or of a constructor, a field,
//! and an element that a function of std passes to a closure. Values are finite
//! and never change, so a recursion that goes to such parts only ends.

use cheby_resolve::LocalId;
use cheby_types::thir::{Body, Callee, ExprId, ExprKind, Stmt};
use rustc_hash::FxHashMap;

use super::super::program::Program;
use super::super::std_models::{self, Model, Over, Passes};
use super::{Origins, smaller_bindings};

/// The parameters of a body, by their place.
pub(super) type Params = FxHashMap<LocalId, usize>;

/// The names of `body` that hold a smaller part of one of `params`, each with
/// the parameter.
pub(super) fn origins(program: &Program<'_>, body: &Body, params: &Params) -> Origins {
    let mut out = Origins::default();
    // An expression comes after its parts, so what an outer pattern binds is
    // known to an inner one the next time.
    loop {
        let before = out.len();
        for expr in &body.exprs {
            add(program, body, params, &expr.kind, &mut out);
        }
        if out.len() == before {
            return out;
        }
    }
}

/// Adds the names that `kind` binds to parts of what is known.
fn add(program: &Program<'_>, body: &Body, params: &Params, kind: &ExprKind, out: &mut Origins) {
    if let ExprKind::Case { subjects, arms, .. } = kind {
        for arm in arms {
            for (pat, &subject) in arm.pats.iter().zip(subjects.iter()) {
                if let Some((from, inside)) = part(body, params, out, subject) {
                    smaller_bindings(pat, from, inside, out);
                }
            }
        }
    }
    if let ExprKind::Block { stmts, .. } = kind {
        for stmt in stmts {
            if let Stmt::Let { pat, init } | Stmt::LetAssert { pat, init, .. } = stmt
                && let Some((from, inside)) = part(body, params, out, *init)
            {
                smaller_bindings(pat, from, inside, out);
            }
        }
    }
    // A function of std that calls its argument for the elements of a list, by
    // its model (D-2545): `list::fold(tree.kids, 0, fn(n, kid) { … })`. An
    // accumulator is no element.
    if let ExprKind::Call {
        callee: Callee::Fn { def, .. },
        args,
    } = kind
        && program.is_std(*def)
        && let Some(Model::Calls(calls)) = std_models::model(&program.path(*def))
        && calls.over == Over::List
        && let Some(&list) = args.first()
        && let Some((from, _)) = part(body, params, out, list)
    {
        let first = match calls.passes {
            Passes::Element | Passes::TwoElements => 0,
            Passes::Accumulator => 1,
            Passes::AtKey => return,
        };
        // The function is the last argument. An accumulator before it may be a
        // closure as well, and what that one gets is no element.
        if let Some(ExprKind::Closure { params: own, .. }) = args
            .get(1..)
            .and_then(<[_]>::last)
            .and_then(|&arg| body.expr(arg))
            .map(|e| &e.kind)
        {
            for param in own.iter().skip(first) {
                smaller_bindings(&param.pat, from, true, out);
            }
        }
    }
}

/// The parameter that the expression `id` is or is a part of, and whether it is
/// a smaller part.
pub(super) fn part(
    body: &Body,
    params: &Params,
    origins: &Origins,
    id: ExprId,
) -> Option<(usize, bool)> {
    let kind = &body.expr(id)?.kind;
    if let ExprKind::Field { base, .. } = kind {
        return part(body, params, origins, *base).map(|(from, _)| (from, true));
    }
    let ExprKind::Local(local) = kind else {
        return None;
    };
    match params.get(local) {
        Some(&from) => Some((from, false)),
        None => origins.get(local).map(|&from| (from, true)),
    }
}
