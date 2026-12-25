//! The local functions and closures that a condition runs, and which of the
//! local functions end (§13.14.4, D-3057).
//!
//! The call graph has the top-level functions only. A recursion through a
//! local function is of its own: the local function calls itself, by its name
//! or from a local function or a closure in it (D-110). A call of the function
//! around it is an edge of the call graph, as any call in its body is, and a
//! closure has no name of its own to call.

use cheby_resolve::LocalId;
use cheby_types::thir::{Body, Callee, ExprId, ExprKind, Param, PatKind, Stmt};
use rustc_hash::{FxHashMap, FxHashSet};

use super::super::program::Program;
use super::parts;

/// The expressions of `body` that evaluating those under `roots` can reach:
/// their parts, and the bodies of the local functions and the closures that
/// they name, which may be written outside them.
pub(crate) fn evaluated(body: &Body, roots: &[ExprId]) -> Vec<ExprId> {
    let named = named_bodies(body);
    let mut out = Vec::new();
    let mut seen: FxHashSet<ExprId> = FxHashSet::default();
    let mut stack = roots.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(expr) = body.expr(id) else {
            continue;
        };
        out.push(id);
        if let ExprKind::Local(local) | ExprKind::SelfRef { local } = &expr.kind {
            stack.extend(named.get(local));
        }
        stack.extend(expr.kind.children());
    }
    out
}

/// The body of each local function of `body`, and each closure that a `let`
/// names (D-3052). A closure that a name gets in another way is a value that
/// nothing follows, and a call of it says nothing.
fn named_bodies(body: &Body) -> FxHashMap<LocalId, ExprId> {
    let mut out = FxHashMap::default();
    for expr in &body.exprs {
        if let ExprKind::LocalFn {
            local, body: inner, ..
        } = &expr.kind
        {
            out.insert(*local, *inner);
        } else if let ExprKind::Block { stmts, .. } = &expr.kind {
            for stmt in stmts {
                if let Stmt::Let { pat, init } = stmt
                    && let PatKind::Bind(local) = pat.kind
                    && matches!(
                        body.expr(*init).map(|e| &e.kind),
                        Some(ExprKind::Closure { .. })
                    )
                {
                    out.insert(local, *init);
                }
            }
        }
    }
    out
}

/// The clauses of every contract in `body`, those of its local functions
/// included, and with `measures` what follows their `decreases`.
pub(super) fn clauses(body: &Body, measures: bool) -> Vec<ExprId> {
    let mut out = Vec::new();
    for expr in &body.exprs {
        if let ExprKind::Contracted { contract, .. } = &expr.kind {
            out.extend(contract.requires.iter().map(|c| c.cond));
            out.extend(contract.ensures.iter().map(|c| c.cond));
            out.extend(contract.decreases.filter(|_| measures));
        }
    }
    out
}

/// Whether the local function `local` of `body`, with the parameters `params`
/// and the body `inner`, names itself nowhere in it, or ends by the shape of
/// its arguments, as a top-level function does.
pub(super) fn ends_by_shape(
    program: &Program<'_>,
    body: &Body,
    local: LocalId,
    params: &[Param],
    inner: ExprId,
) -> bool {
    let is_own = |id: ExprId| {
        matches!(
            body.expr(id).map(|e| &e.kind),
            Some(ExprKind::Local(l) | ExprKind::SelfRef { local: l }) if *l == local
        )
    };
    let mut uses = 0_usize;
    let mut calls: Vec<&[ExprId]> = Vec::new();
    for id in evaluated(body, &[inner]) {
        uses = uses.saturating_add(usize::from(is_own(id)));
        if let Some(ExprKind::Call {
            callee: Callee::Value(target),
            args,
        }) = body.expr(id).map(|e| &e.kind)
            && is_own(*target)
        {
            calls.push(args);
        }
    }
    if uses == 0 {
        return true;
    }
    // What gets the function as a value may call it with anything.
    if uses != calls.len() {
        return false;
    }
    let own: parts::Params = params
        .iter()
        .enumerate()
        .filter_map(|(i, param)| {
            // The parts of another pattern are no arguments to follow.
            if let PatKind::Bind(local) = param.pat.kind {
                Some((local, i))
            } else {
                None
            }
        })
        .collect();
    super::shrinks(program, body, &own, params.len(), calls)
}

/// Whether each local function of `body` ends by the shape of its arguments,
/// or has a measure where `measured` says that one is proved.
pub(super) fn all_end(program: &Program<'_>, body: &Body, measured: bool) -> bool {
    body.exprs.iter().all(|expr| {
        let ExprKind::LocalFn {
            local,
            params,
            body: inner,
        } = &expr.kind
        else {
            return true;
        };
        let has_measure = matches!(
            body.expr(*inner).map(|e| &e.kind),
            Some(ExprKind::Contracted { contract, .. }) if contract.decreases.is_some()
        );
        measured && has_measure || ends_by_shape(program, body, *local, params, *inner)
    })
}
