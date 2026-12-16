//! Which locals may hold a handle (js-backend.md §6). Only their counts are
//! written.

use cheby_mir::{Operand, Repr, Rvalue, Stmt};

use crate::emit::Unit;
use crate::emit::cfg::Cfg;

/// For each local of `cfg`, whether it may hold a handle.
pub(super) fn locals(cx: &Unit<'_>, cfg: &Cfg<'_>) -> Vec<bool> {
    let mut holds: Vec<bool> = cfg
        .locals
        .iter()
        .map(|decl| {
            decl.repr == Repr::Value && decl.ty.is_none_or(|ty| !cx.defs.handle_free(ty))
        })
        .collect();
    // A uniform value without a type that is a number or a `Bool`.
    for node in &cfg.nodes {
        for step in &node.steps {
            let Stmt::Assign { dst, value } = step.stmt else {
                continue;
            };
            let scalar = match value {
                Rvalue::Box { .. } => *dst,
                Rvalue::Unbox {
                    value: Operand::Local(l),
                    ..
                } => *l,
                _ => continue,
            };
            if let Some(h) = holds.get_mut(cfg.local(node.source, scalar)) {
                *h = false;
            }
        }
    }
    holds
}
