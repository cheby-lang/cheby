//! Where `==` or hashing may reach a function value or a handle, which panics
//! (§3.13, D-2548): the built-in operator, and the functions of std that
//! compare or hash the values they are given (D-3058).

use cheby_iface::{DefId, ItemSig, Ty, TyKind, builtin};
use cheby_types::thir::{BinOpKind, Callee, ExprKind, OpImpl};

use super::super::program::Program;
use super::super::sorts::{is_external, subst};

/// Whether `==` on a type can reach a function value or a handle (§3.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Reach {
    Never,
    Maybe,
    Always,
}

/// Whether `==` on `ty` may reach a function value or a handle.
pub(crate) fn reach(program: &Program<'_>, ty: Ty, seen: &mut Vec<Ty>) -> Reach {
    match program.kind(ty) {
        TyKind::Fn { .. } => Reach::Always,
        TyKind::Param(_) | TyKind::Dyn { .. } => Reach::Maybe,
        TyKind::Never | TyKind::Error => Reach::Never,
        TyKind::Tuple(elems) => elems
            .iter()
            .map(|&e| reach(program, e, seen))
            .max()
            .unwrap_or(Reach::Never),
        TyKind::Named { def, args } => {
            if is_external(program, *def) {
                return Reach::Always;
            }
            if *def == builtin::LIST || *def == builtin::MAP || *def == builtin::SET {
                let inner = args
                    .iter()
                    .map(|&a| reach(program, a, seen))
                    .max()
                    .unwrap_or(Reach::Never);
                return inner.min(Reach::Maybe);
            }
            if seen.contains(&ty) {
                return Reach::Never;
            }
            seen.push(ty);
            let mut out = Reach::Never;
            for ctor in program.ctors(*def) {
                if let Some(ItemSig::Ctor(sig)) = program.item(ctor).map(|i| &i.sig) {
                    let tys: Vec<Ty> = match &sig.fields {
                        cheby_iface::CtorFields::Unit => Vec::new(),
                        cheby_iface::CtorFields::Positional(tys) => tys.to_vec(),
                        cheby_iface::CtorFields::Named(fields) => {
                            fields.iter().map(|&(_, t)| t).collect()
                        }
                    };
                    for field in tys {
                        let field = subst(program, field, args);
                        if reach(program, field, seen) != Reach::Never {
                            out = Reach::Maybe;
                        }
                    }
                }
            }
            out
        }
    }
}

/// The kernels over a `Map` or a `Set` that hash no key.
const NO_HASH: [&str; 6] = ["new", "size", "is_empty", "keys", "values", "to_list"];

/// Whether the function `def` of std, called at `ty_args`, may compare or hash
/// a function value or a handle. Its contract does not say so, since the panic
/// is that of `==` (§3.13).
pub(crate) fn compared(program: &Program<'_>, def: DefId, ty_args: &[Ty]) -> bool {
    let mut seen = Vec::new();
    let mut work = vec![(def, ty_args.to_vec())];
    while let Some(call) = work.pop() {
        // A body of std compares what its type arguments are.
        if seen.contains(&call) || !call.1.iter().any(|&ty| may_reach(program, ty)) {
            continue;
        }
        let (def, ty_args) = &call;
        if kernel_keys(program, *def)
            .into_iter()
            .any(|key| may_reach(program, subst(program, key, ty_args)))
        {
            return true;
        }
        let body = program.any_fn(*def).and_then(|f| f.body.as_ref());
        for expr in body.iter().flat_map(|body| &body.exprs) {
            match &expr.kind {
                ExprKind::Binary {
                    op: BinOpKind::Eq | BinOpKind::Ne,
                    lhs,
                    ..
                } => {
                    let ty = body.and_then(|b| b.expr(*lhs)).map_or(Ty::ERROR, |e| e.ty);
                    if may_reach(program, subst(program, ty, ty_args)) {
                        return true;
                    }
                }
                ExprKind::Call {
                    callee:
                        Callee::Fn {
                            def, ty_args: at, ..
                        },
                    ..
                }
                | ExprKind::FnRef {
                    def, ty_args: at, ..
                }
                | ExprKind::Binary {
                    imp:
                        OpImpl::Call(Callee::Fn {
                            def, ty_args: at, ..
                        }),
                    ..
                }
                | ExprKind::Neg {
                    imp:
                        OpImpl::Call(Callee::Fn {
                            def, ty_args: at, ..
                        }),
                    ..
                } => {
                    let at = at.iter().map(|&ty| subst(program, ty, ty_args)).collect();
                    work.push((*def, at));
                }
                ExprKind::Lit(_)
                | ExprKind::Local(_)
                | ExprKind::Ctor { .. }
                | ExprKind::Call { .. }
                | ExprKind::Block { .. }
                | ExprKind::ConstRef { .. }
                | ExprKind::Closure { .. }
                | ExprKind::LocalFn { .. }
                | ExprKind::SelfRef { .. }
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
                | ExprKind::Contracted { .. }
                | ExprKind::Refined { .. }
                | ExprKind::CallSite(_)
                | ExprKind::Error => {}
                // A kind added since may compare for all that is known.
                _ => return true,
            }
        }
        seen.push(call);
    }
    false
}

fn may_reach(program: &Program<'_>, ty: Ty) -> bool {
    reach(program, ty, &mut Vec::new()) != Reach::Never
}

/// The types that `def` hashes or compares in foreign code, where it has some:
/// the keys of each `Map` and the elements of each `Set` of its signature, and
/// what `list::unique` compares.
fn kernel_keys(program: &Program<'_>, def: DefId) -> Vec<Ty> {
    let foreign = program
        .any_fn(def)
        .is_none_or(|f| f.body.is_none() || f.native_external.is_some() || f.js_external.is_some());
    let Some(sig) = program.fn_sig(def).filter(|_| foreign) else {
        return Vec::new();
    };
    let tys = sig.params.iter().map(|p| p.ty);
    if program.path(def) == "std::list::unique" {
        return tys.collect();
    }
    if NO_HASH.contains(&program.short_name(def)) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack: Vec<Ty> = tys.chain([sig.ret]).collect();
    while let Some(ty) = stack.pop() {
        match program.kind(ty) {
            TyKind::Named { def, args } => {
                if *def == builtin::MAP || *def == builtin::SET {
                    out.extend(args.first());
                }
                stack.extend(args);
            }
            TyKind::Tuple(elems) => stack.extend(elems),
            TyKind::Fn { params, ret } => stack.extend(params.iter().chain([ret])),
            TyKind::Param(_) | TyKind::Dyn { .. } | TyKind::Never | TyKind::Error => {}
        }
    }
    out
}
