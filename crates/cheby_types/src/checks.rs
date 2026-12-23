//! The checks of a body, in one order that the prover and every build share
//! (D-2880).
//!
//! `cheby verify` writes a line of `cheby.proofs` for a check it proved, and
//! names it by its function, a word and a number, such as
//! `geometry::area requires #1` (D-2537). A build turns the number back into
//! the check it leaves out. Both count the checks that [`checks`] lists, so
//! they agree as long as the body is the one that was proved, which the
//! line's hash says.
//!
//! The list holds what the tree under the body's value holds, in the order
//! of evaluation with a part before the whole: the same tree that the hash
//! covers. An expression that the tree does not reach has no check here.

use cheby_iface::{DefId, IfaceItem, ItemSig, Refine, Ty, TyInterner, TyKind};
use cheby_resolve::LocalId;
use rustc_hash::FxHashSet;

use crate::thir::{Body, Callee, Check, Contract, ExprId, ExprKind, OpImpl, PatKind, Stmt};

/// A wrapper that a proof may leave out, with what it wraps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrapper {
    pub check: Check,
    /// The local that holds the wrapped value.
    pub local: LocalId,
    /// The function type's shape, a [`Refine::Fn`].
    pub shape: Refine,
}

/// The checks of `body` in the order their lines count them. `own_contract`
/// is false for the check of a type or a refined alias, whose clauses are
/// what it is and no check of its own. `item` reads any item the body may
/// name.
#[must_use]
#[expect(clippy::too_many_lines, reason = "one arm per kind of expression")]
pub fn checks<'a>(
    body: &Body,
    own_contract: bool,
    types: &TyInterner,
    item: &dyn Fn(DefId) -> Option<&'a IfaceItem>,
) -> Vec<Check> {
    let local_fns = checked_local_fns(body);
    let wrappers = wrappers(body);
    let shaped: FxHashSet<LocalId> = wrappers.iter().map(|w| w.local).collect();
    let requires = |def: DefId| {
        matches!(
            item(def).map(|i| &i.sig),
            Some(ItemSig::Fn(sig)) if sig.contract.as_ref().is_some_and(|c| c.check.is_some())
        )
    };
    let builds_checked = |ty: Ty| {
        let TyKind::Named { def, .. } = types.kind(ty) else {
            return false;
        };
        matches!(item(*def).map(|i| &i.sig), Some(ItemSig::Type(t)) if t.check.is_some())
    };
    let mut out = Vec::new();
    for id in in_order(body) {
        let Some(expr) = body.expr(id) else {
            continue;
        };
        match &expr.kind {
            ExprKind::Call { callee, .. } => {
                let checked = match callee {
                    Callee::Fn { def, .. } => {
                        requires(*def)
                            || body
                                .call_sites
                                .iter()
                                .any(|s| s.call == id && requires(s.written))
                    }
                    Callee::Value(target) => match body.expr(*target).map(|e| &e.kind) {
                        Some(ExprKind::Local(l) | ExprKind::SelfRef { local: l }) => {
                            local_fns.contains(l) || shaped.contains(l)
                        }
                        _ => false,
                    },
                    Callee::Ctor { .. } | Callee::Iface { .. } | Callee::Dyn { .. } => false,
                };
                if checked {
                    out.push(Check::Requires(id));
                }
                if matches!(callee, Callee::Ctor { .. }) && builds_checked(expr.ty) {
                    out.push(Check::Construction(id));
                }
            }
            ExprKind::Binary { imp, .. } | ExprKind::Neg { imp, .. } => {
                if let OpImpl::Call(Callee::Fn { def, .. }) = imp
                    && requires(*def)
                {
                    out.push(Check::Requires(id));
                }
            }
            ExprKind::Ctor { .. } | ExprKind::Record { .. } | ExprKind::RecordUpdate { .. } => {
                // An update's inner values may have checks where its own
                // type has none.
                let inner = matches!(
                    &expr.kind,
                    ExprKind::RecordUpdate { fields, .. }
                        if fields.iter().any(|f| !f.inner.is_empty())
                );
                if inner || builds_checked(expr.ty) {
                    out.push(Check::Construction(id));
                }
            }
            ExprKind::Contracted { contract, .. } => {
                if id == body.value && !own_contract {
                    continue;
                }
                out.extend(
                    wrappers
                        .iter()
                        .map(|w| w.check)
                        .filter(|c| matches!(c, Check::WrapParam { at, .. } if *at == id)),
                );
                if contract
                    .ret
                    .as_ref()
                    .is_some_and(|r| r.shape.checks_value())
                {
                    out.push(Check::Ensures { at: id, clause: 0 });
                }
                for (clause, _) in (1_u32..).zip(&contract.ensures) {
                    out.push(Check::Ensures { at: id, clause });
                }
            }
            ExprKind::Refined { check, .. } => {
                if check.shape.checks_value() {
                    out.push(Check::Refined(id));
                }
                if wrappers.iter().any(|w| w.check == Check::WrapLet(id)) {
                    out.push(Check::WrapLet(id));
                }
            }
            ExprKind::Closure { params, .. } => {
                for (index, param) in (0_u32..).zip(params) {
                    if param
                        .refine
                        .as_ref()
                        .is_some_and(|r| r.shape.checks_value())
                    {
                        out.push(Check::Param { closure: id, index });
                    }
                }
            }
            ExprKind::Block { stmts, .. } => {
                for (index, stmt) in (0_u32..).zip(stmts) {
                    match stmt {
                        Stmt::Assert { .. } => out.push(Check::Assert { block: id, index }),
                        Stmt::LetAssert { .. } => out.push(Check::Pattern { block: id, index }),
                        Stmt::Let { .. } | Stmt::Expr(_) => {}
                    }
                }
            }
            ExprKind::Lit(_)
            | ExprKind::Local(_)
            | ExprKind::FnRef { .. }
            | ExprKind::ConstRef { .. }
            | ExprKind::LocalFn { .. }
            | ExprKind::SelfRef { .. }
            | ExprKind::Case { .. }
            | ExprKind::Field { .. }
            | ExprKind::Tuple(_)
            | ExprKind::List { .. }
            | ExprKind::Not(_)
            | ExprKind::Interpolate { .. }
            | ExprKind::Panic { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::CallSite(_)
            | ExprKind::Error => {}
        }
    }
    out
}

/// The check that line `number` of the word `word` stands for, counted from
/// 1, among `checks`.
#[must_use]
pub fn numbered(checks: &[Check], word: &str, number: u32) -> Option<Check> {
    let at = usize::try_from(number).ok()?.checked_sub(1)?;
    checks.iter().filter(|c| c.word() == word).nth(at).copied()
}

/// The expressions of the tree under `body`'s value, each once, a part
/// before the whole.
#[must_use]
pub fn in_order(body: &Body) -> Vec<ExprId> {
    let mut out = Vec::new();
    let mut seen: FxHashSet<ExprId> = FxHashSet::default();
    // Each entry is an expression, and whether its parts are done.
    let mut stack = vec![(body.value, false)];
    while let Some((id, done)) = stack.pop() {
        if done {
            out.push(id);
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        stack.push((id, true));
        if let Some(expr) = body.expr(id) {
            stack.extend(expr.kind.children().into_iter().rev().map(|c| (c, false)));
        }
    }
    out
}

/// The local functions of `body` whose calls check something: `requires`
/// clauses or refined parameters.
fn checked_local_fns(body: &Body) -> FxHashSet<LocalId> {
    let mut out = FxHashSet::default();
    for expr in &body.exprs {
        if let ExprKind::LocalFn {
            local, body: inner, ..
        } = &expr.kind
            && let Some(contract) = contract_of(body, *inner)
            && (!contract.requires.is_empty()
                || contract
                    .params
                    .iter()
                    .flatten()
                    .any(|r| r.shape.checks_value()))
        {
            out.insert(*local);
        }
    }
    out
}

/// The contract around the expression `id`, if it has one.
fn contract_of(body: &Body, id: ExprId) -> Option<&Contract> {
    match body.expr(id).map(|e| &e.kind) {
        Some(ExprKind::Contracted { contract, .. }) => Some(contract),
        _ => None,
    }
}

/// The wrappers of `body` that a proof may leave out: those of parameters
/// and `let` bindings whose whole written type is a function type with
/// refined parameters (D-2882). One inside data stays, since what reads the
/// data may call it from anywhere, and so does one of a function type that
/// takes such functions in turn: it checks what the value calls its arguments
/// with, which no call of the value proves (D-3020).
#[must_use]
pub fn wrappers(body: &Body) -> Vec<Wrapper> {
    let mut out = Vec::new();
    let mut of_params = |at: ExprId, contract: &Contract, locals: &[Option<LocalId>]| {
        for ((index, refined), local) in (0_u32..).zip(&contract.params).zip(locals) {
            if let (Some(refined), Some(local)) = (refined, local)
                && may_go(&refined.shape)
            {
                out.push(Wrapper {
                    check: Check::WrapParam { at, index },
                    local: *local,
                    shape: refined.shape.clone(),
                });
            }
        }
    };
    if let Some(contract) = contract_of(body, body.value) {
        let locals: Vec<Option<LocalId>> = body.params.iter().map(|&l| Some(l)).collect();
        of_params(body.value, contract, &locals);
    }
    for expr in &body.exprs {
        if let ExprKind::LocalFn {
            params,
            body: inner,
            ..
        } = &expr.kind
            && let Some(contract) = contract_of(body, *inner)
        {
            let locals: Vec<Option<LocalId>> = params.iter().map(|p| bound(&p.pat.kind)).collect();
            of_params(*inner, contract, &locals);
        }
    }
    for expr in &body.exprs {
        let ExprKind::Block { stmts, .. } = &expr.kind else {
            continue;
        };
        for stmt in stmts {
            if let Stmt::Let { pat, init } = stmt
                && let Some(local) = bound(&pat.kind)
                && let Some(ExprKind::Refined { check, .. }) = body.expr(*init).map(|e| &e.kind)
                && may_go(&check.shape)
            {
                out.push(Wrapper {
                    check: Check::WrapLet(*init),
                    local,
                    shape: check.shape.clone(),
                });
            }
        }
    }
    out
}

/// Whether the wrapper of `shape` checks nothing once the calls of the value
/// are proved.
fn may_go(shape: &Refine) -> bool {
    matches!(shape, Refine::Fn(_)) && !shape.takes_functions()
}

/// The local that a pattern of one name binds.
const fn bound(pat: &PatKind) -> Option<LocalId> {
    if let PatKind::Bind(local) = pat {
        Some(*local)
    } else {
        None
    }
}

/// The calls through the value that `wrapper` holds, when every use of it is
/// one, or passes it to a function whose parameter has the same shape, which
/// wraps or proves it again: the wrapper checks nothing when each of these
/// calls is proved (D-2882). `None` when the value goes anywhere else.
/// `param` gives the shape of a function's parameter by its index.
#[must_use]
pub fn wrapper_calls(
    body: &Body,
    wrapper: &Wrapper,
    param: &dyn Fn(DefId, usize) -> Option<Refine>,
) -> Option<Vec<ExprId>> {
    let mut calls = Vec::new();
    // The uses that are accounted for, by the expression that names it.
    let mut known: FxHashSet<ExprId> = FxHashSet::default();
    let names: FxHashSet<ExprId> = body
        .exprs
        .iter_enumerated()
        .filter(|(_, e)| {
            matches!(&e.kind, ExprKind::Local(l) | ExprKind::SelfRef { local: l } if *l == wrapper.local)
        })
        .map(|(id, _)| id)
        .collect();
    let tree = in_order(body);
    for &id in &tree {
        let Some(ExprKind::Call { callee, args }) = body.expr(id).map(|e| &e.kind) else {
            continue;
        };
        if let Callee::Value(target) = callee
            && names.contains(target)
        {
            known.insert(*target);
            calls.push(id);
        }
        if let Callee::Fn { def, .. } = callee {
            for (i, arg) in args.iter().enumerate() {
                if names.contains(arg) && param(*def, i).as_ref() == Some(&wrapper.shape) {
                    known.insert(*arg);
                }
            }
        }
    }
    tree.iter()
        .filter(|id| names.contains(id))
        .all(|id| known.contains(id))
        .then_some(calls)
}
