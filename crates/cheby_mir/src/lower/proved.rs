//! The checks that `cheby.proofs` proves, left out of the code (D-2536,
//! D-2883).
//!
//! The driver marks them in [`thir::Body::proved`]. A clause, a refined
//! alias of a type annotation and a wrapper leave the body here, before it
//! is lowered, so nothing after this knows they were written. The check of a
//! call and of a construction is part of lowering the expression, which
//! asks [`BodyCx::proves_call`] and [`BodyCx::proves_construction`].
//!
//! The walk of reachability still reads the whole body, so a warm command,
//! which walks recorded summaries, reaches what a cold one does (D-1178). A
//! check's function that nothing calls any more is then compiled for
//! nothing.

use std::borrow::Cow;

use cheby_iface::Refine;
use cheby_types::thir::{self, Check, ExprId, ExprKind, Refined};

use crate::lower::body::BodyCx;

/// `f` without the clauses, the refined aliases and the wrappers that a
/// proof covers.
pub(super) fn strip(f: &thir::FnDef) -> Cow<'_, thir::FnDef> {
    if f.body.as_ref().is_none_or(|body| body.proved.is_empty()) {
        return Cow::Borrowed(f);
    }
    let mut f = f.clone();
    if let Some(body) = &mut f.body {
        for check in body.proved.clone() {
            leave_out(body, check);
        }
        // A clause that is left out moves the ones after it, so the clauses
        // go together.
        let ids: Vec<ExprId> = body.exprs.indices().collect();
        for id in ids {
            let proved = |clause: usize| {
                u32::try_from(clause)
                    .ok()
                    .and_then(|n| n.checked_add(1))
                    .is_some_and(|clause| {
                        body.proved
                            .binary_search(&Check::Ensures { at: id, clause })
                            .is_ok()
                    })
            };
            if let Some(ExprKind::Contracted { contract, .. }) =
                body.exprs.get_mut(id).map(|e| &mut e.kind)
                && (0..contract.ensures.len()).any(proved)
            {
                contract.ensures = std::mem::take(&mut contract.ensures)
                    .into_vec()
                    .into_iter()
                    .enumerate()
                    .filter(|(n, _)| !proved(*n))
                    .map(|(_, clause)| clause)
                    .collect();
            }
        }
    }
    Cow::Owned(f)
}

/// Takes `check` out of `body`, unless lowering the expression leaves it
/// out.
fn leave_out(body: &mut thir::Body, check: Check) {
    match check {
        Check::Refined(id) | Check::WrapLet(id) => {
            let Some(expr) = body.exprs.get_mut(id) else {
                return;
            };
            let ExprKind::Refined {
                value,
                check: refined,
            } = &mut expr.kind
            else {
                return;
            };
            let left = if matches!(check, Check::WrapLet(_)) {
                None
            } else {
                refined.shape.wrap_part()
            };
            match left {
                Some(shape) => refined.shape = shape,
                None => {
                    expr.kind = ExprKind::Block {
                        stmts: Box::default(),
                        tail: Some(*value),
                    };
                }
            }
        }
        Check::Param { closure, index } => {
            if let Some(ExprKind::Closure { params, .. }) =
                body.exprs.get_mut(closure).map(|e| &mut e.kind)
                && let Some(param) = usize::try_from(index).ok().and_then(|i| params.get_mut(i))
            {
                param.refine = param
                    .refine
                    .take()
                    .and_then(|r| unchecked(*r))
                    .map(Box::new);
            }
        }
        Check::Ensures { at, clause: 0 } => {
            if let Some(ExprKind::Contracted { contract, .. }) =
                body.exprs.get_mut(at).map(|e| &mut e.kind)
            {
                contract.ret = contract.ret.take().and_then(unchecked);
            }
        }
        Check::WrapParam { at, index } => {
            if let Some(ExprKind::Contracted { contract, .. }) =
                body.exprs.get_mut(at).map(|e| &mut e.kind)
                && let Some(param) = usize::try_from(index)
                    .ok()
                    .and_then(|i| contract.params.get_mut(i))
                && param
                    .as_ref()
                    .is_some_and(|r| matches!(r.shape, Refine::Fn(_)))
            {
                *param = None;
            }
        }
        // The other clauses go together in [`strip`]; the rest is lowering's,
        // or stays in every build (D-2536).
        Check::Ensures { .. }
        | Check::Requires(_)
        | Check::Construction(_)
        | Check::Assert { .. }
        | Check::Pattern { .. } => {}
    }
}

/// `refined` without its checks: what it still wraps, if anything.
fn unchecked(refined: Refined) -> Option<Refined> {
    refined
        .shape
        .wrap_part()
        .map(|shape| Refined { shape, ..refined })
}

impl BodyCx<'_, '_> {
    /// Whether a proof leaves out the check of the `requires` clauses at the
    /// call `call`.
    pub(super) fn proves_call(&self, call: ExprId) -> bool {
        self.body.is_proved(Check::Requires(call))
    }

    /// Whether a proof leaves out the check of the value that `built`
    /// builds.
    pub(super) fn proves_construction(&self, built: ExprId) -> bool {
        self.body.is_proved(Check::Construction(built))
    }
}
