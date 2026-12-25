//! Free-variable analysis over THIR (D4).
//!
//! THIR has no capture lists, and [`thir::Body::locals`] is shared by a
//! body and every closure and local function nested in it. A closure
//! therefore captures exactly the locals it uses (directly or through a
//! closure nested in it) whose binding is outside it. No shadowing
//! (D-051) makes every local's binding site unique, so "bound inside"
//! is a set of local ids, not a scope chain.
//!
//! A local function's own name is never one of its captures: inside its
//! body every reference to it is [`ExprKind::SelfRef`], which lowering
//! turns into the closure's `self` (D-453, D-499). A closure nested in the
//! local function that names it does capture it, like any outer local.
//!
//! A call of a local function evaluates the function's `requires` clauses
//! where it stands (D-2331), and so does each call of its value (D-2951), so
//! what the clauses use counts as used by the function's name ([`uses`],
//! D-2897).

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::Ice;
use cheby_resolve::LocalId;
use cheby_types::thir::{self, ExprId, ExprKind, Param, PatKind};

/// The local functions of a body that have a contract, with their
/// parameters: [`local_contracts`].
pub(crate) type LocalContracts<'a> = BTreeMap<LocalId, (&'a [Param], &'a thir::Contract)>;

/// The outer locals that a closure or local function with `params` and
/// body `value` uses, in first-use order (evaluation order, §5.15.1, then
/// nested bodies in place), so capture order never depends on hashing
/// (D-264). What the clauses of a local function it names use comes last
/// (D-2897). `contracts` are the body's [`local_contracts`]. `own` is a local function's own name, which is never a
/// capture.
///
/// # Errors
///
/// An [`Ice`] for an expression id outside `body`.
pub(crate) fn free_locals(
    body: &thir::Body,
    contracts: &LocalContracts<'_>,
    params: &[Param],
    value: ExprId,
    own: Option<LocalId>,
) -> Result<Vec<LocalId>, Ice> {
    let mut bound: BTreeSet<LocalId> = BTreeSet::new();
    bound.extend(own);
    for p in params {
        bind_pat(&p.pat, &mut bound);
    }
    let Uses {
        exprs,
        params: outer,
    } = uses(body, contracts, value)?;
    for p in outer {
        bind_pat(&p.pat, &mut bound);
    }
    // First pass: every local bound inside the closure.
    for &id in &exprs {
        let e = expr(body, id)?;
        for (_, pat) in e.kind.pats() {
            bind_pat(pat, &mut bound);
        }
        if let ExprKind::LocalFn { local, .. } = &e.kind {
            bound.insert(*local);
        }
    }
    // Second pass: uses of the others, in order.
    let mut seen: BTreeSet<LocalId> = BTreeSet::new();
    let mut out = Vec::new();
    for &id in &exprs {
        let used = match &expr(body, id)?.kind {
            ExprKind::Local(l) | ExprKind::SelfRef { local: l } => *l,
            ExprKind::Lit(_)
            | ExprKind::Ctor { .. }
            | ExprKind::Call { .. }
            | ExprKind::Block { .. }
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::Closure { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::Case { .. }
            | ExprKind::Field { .. }
            | ExprKind::Record { .. }
            | ExprKind::RecordUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error
            | _ => continue,
        };
        if !bound.contains(&used) && seen.insert(used) {
            out.push(used);
        }
    }
    Ok(out)
}

/// The expressions that the code of an expression evaluates ([`uses`]).
pub(crate) struct Uses<'a> {
    pub(crate) exprs: Vec<ExprId>,
    /// The parameters of the named local functions, which their clauses
    /// bind to the arguments of a call.
    params: Vec<&'a Param>,
}

/// The expressions that the code of `root` evaluates: its [`subtree`], then
/// the `requires` clauses, with their messages, of each local function that it
/// names, and of those that the clauses name, since the caller evaluates them
/// at the call (D-2331, D-2897), and the function's value at each call of it
/// (D-2951).
pub(crate) fn uses<'a>(
    body: &thir::Body,
    contracts: &LocalContracts<'a>,
    root: ExprId,
) -> Result<Uses<'a>, Ice> {
    let mut out = Uses {
        exprs: subtree(body, root)?,
        params: Vec::new(),
    };
    let mut named: BTreeSet<LocalId> = BTreeSet::new();
    let mut at = 0_usize;
    while let Some(&id) = out.exprs.get(at) {
        at = at.saturating_add(1);
        let (ExprKind::Local(f) | ExprKind::SelfRef { local: f }) = expr(body, id)?.kind else {
            continue;
        };
        let Some(&(params, contract)) = contracts.get(&f) else {
            continue;
        };
        if !named.insert(f) {
            continue;
        }
        out.params.extend(params);
        for clause in &contract.requires {
            out.exprs.extend(subtree(body, clause.cond)?);
            if let Some(message) = clause.message {
                out.exprs.extend(subtree(body, message)?);
            }
        }
    }
    Ok(out)
}

/// The parameters and the contract of each local function of `body` that has
/// a contract. A body's lowering finds them once, since a large literal asks
/// for the uses of each of its items.
pub(crate) fn local_contracts(body: &thir::Body) -> LocalContracts<'_> {
    body.exprs
        .iter()
        .filter_map(|e| {
            let ExprKind::LocalFn {
                local,
                params,
                body: value,
            } = &e.kind
            else {
                return None;
            };
            match body.expr(*value).map(|b| &b.kind) {
                Some(ExprKind::Contracted { contract, .. }) => {
                    Some((*local, (&**params, &**contract)))
                }
                _ => None,
            }
        })
        .collect()
}

/// The expressions of the tree rooted at `root` in pre-order, children in
/// evaluation order, nested closure bodies included. An explicit stack
/// keeps deep expressions off the Rust stack.
pub(crate) fn subtree(body: &thir::Body, root: ExprId) -> Result<Vec<ExprId>, Ice> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push(id);
        let mut kids = expr(body, id)?.kind.children();
        kids.reverse();
        stack.extend(kids);
    }
    Ok(out)
}

fn expr(body: &thir::Body, id: ExprId) -> Result<&thir::Expr, Ice> {
    body.expr(id)
        .ok_or_else(|| Ice::new(format!("no THIR expression {id:?}")))
}

fn bind_pat(pat: &thir::Pat, bound: &mut BTreeSet<LocalId>) {
    pat.walk(&mut |p| match &p.kind {
        PatKind::Bind(l) | PatKind::As { local: l, .. } => {
            bound.insert(*l);
        }
        PatKind::Wild
        | PatKind::Lit(_)
        | PatKind::Ctor { .. }
        | PatKind::Tuple(_)
        | PatKind::List { .. }
        | PatKind::Or(_)
        | _ => {}
    });
}
