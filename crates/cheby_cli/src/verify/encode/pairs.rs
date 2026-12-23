//! The pairs of a type and an interface (§13.14.4, D-2577): the proof that a
//! type's functions keep the interface's contract, and what is known of a call
//! through a bound or a `dyn` value.
//!
//! The proof of a pair takes any arguments that meet the interface's
//! `requires` clauses, which every package checks, and calls the type's
//! function (D-2994). What that function requires is proved from them, and what
//! the interface ensures from what the function does. A clause's calls on `Self`
//! are calls of the type's functions.

use std::collections::BTreeMap;
use std::rc::Rc;

use cheby_types::checks::{is_self, self_uses};
use cheby_types::thir::Callee;

use super::flows::Flow;
use super::{
    Body, Contract, DefId, Encoder, ExprId, ExprKind, Facts, Frame, Kind, Level, Program, Span,
    Stated, Ty, Unsupported, match_ty, subst,
};

/// What a run found of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    /// The type's functions keep the contract.
    Proved,
    /// They may break it, which an error says.
    Reported,
    /// The prover has nothing to say of it, so its checks stay.
    Kept,
}

/// The functions of a type that an interface's calls on `Self` reach.
#[derive(Clone, Debug)]
pub(crate) struct SelfFns {
    /// The type, with the type parameters of the function being proved.
    self_ty: Ty,
    fns: BTreeMap<&'static str, DefId>,
}

impl SelfFns {
    /// The type's functions, by their names.
    pub(super) const fn fns(&self) -> &BTreeMap<&'static str, DefId> {
        &self.fns
    }
}

/// The expressions of `body` whose value is that of the function, the local
/// function or the closure around them: a call there is a tail call, or
/// becomes one once the lines of a contract hold (D-2995).
fn is_tail(body: &Body, id: ExprId) -> bool {
    let mut stack = vec![body.value];
    for expr in &body.exprs {
        if let ExprKind::Closure { body: inner, .. } | ExprKind::LocalFn { body: inner, .. } =
            &expr.kind
        {
            stack.push(*inner);
        }
    }
    while let Some(at) = stack.pop() {
        if at == id {
            return true;
        }
        match body.expr(at).map(|e| &e.kind) {
            Some(
                ExprKind::Contracted { body: inner, .. } | ExprKind::Refined { value: inner, .. },
            ) => stack.push(*inner),
            Some(ExprKind::Block { tail, .. }) => stack.extend(tail),
            Some(ExprKind::Case { arms, .. }) => stack.extend(arms.iter().map(|a| a.body)),
            Some(ExprKind::Binary { rhs, .. }) => stack.push(*rhs),
            Some(
                ExprKind::Lit(_)
                | ExprKind::Local(_)
                | ExprKind::Ctor { .. }
                | ExprKind::Call { .. }
                | ExprKind::FnRef { .. }
                | ExprKind::ConstRef { .. }
                | ExprKind::Closure { .. }
                | ExprKind::LocalFn { .. }
                | ExprKind::SelfRef { .. }
                | ExprKind::Field { .. }
                | ExprKind::Record { .. }
                | ExprKind::RecordUpdate { .. }
                | ExprKind::Tuple(_)
                | ExprKind::List { .. }
                | ExprKind::Not(_)
                | ExprKind::Neg { .. }
                | ExprKind::Interpolate { .. }
                | ExprKind::Panic { .. }
                | ExprKind::DynCoerce { .. }
                | ExprKind::CallSite(_)
                | ExprKind::Error,
            )
            | None => {}
            // A kind added since may have a tail (D-3058).
            Some(_) => return true,
        }
    }
    false
}

/// The types that the type parameters of `def` stand for where the function
/// meets `iface_fn` for `self_ty`.
fn self_args(program: &Program<'_>, def: DefId, iface_fn: DefId, self_ty: Ty) -> Option<Vec<Ty>> {
    let sig = program.fn_sig(def)?;
    let wanted = program.iface_fn_sig(iface_fn)?;
    let mut out = vec![None; sig.generics.params.len()];
    for (own, of) in sig.params.iter().zip(&wanted.params) {
        let actual = subst(program, of.ty, &[self_ty]);
        match_ty(program, own.ty, actual, &mut out);
    }
    match_ty(
        program,
        sig.ret,
        subst(program, wanted.ret, &[self_ty]),
        &mut out,
    );
    out.into_iter().collect()
}

/// The type that `Self` is where `def` meets `iface_fn`: that of the
/// function's signature, so what is proved is proved for all of its type
/// parameters.
fn self_ty(program: &Program<'_>, def: DefId, iface_fn: DefId) -> Option<Ty> {
    let sig = program.fn_sig(def)?;
    let wanted = program.iface_fn_sig(iface_fn)?;
    let mut out = [None];
    for (own, of) in sig.params.iter().zip(&wanted.params) {
        match_ty(program, of.ty, own.ty, &mut out);
    }
    match_ty(program, wanted.ret, sig.ret, &mut out);
    let [found] = out;
    found
}

/// The obligations of the pair whose type has the functions `fns`, by their
/// names, for the function `iface_fn` of the interface: for every argument that
/// the interface allows, the type's function accepts it, and gives a result
/// that the interface promises. They are reported at `span`.
#[must_use]
pub(crate) fn pair_obligations<'p>(
    program: &'p Program<'p>,
    facts: &'p Facts,
    level: Level,
    iface_fn: DefId,
    fns: &BTreeMap<&'static str, DefId>,
    span: Span,
) -> Stated {
    let mut encoder = Encoder::new(program, facts, level, iface_fn);
    let result = encoder.pair(iface_fn, fns, span);
    encoder.stated(result, span)
}

impl<'p> Encoder<'p> {
    fn pair(
        &mut self,
        iface_fn: DefId,
        fns: &BTreeMap<&'static str, DefId>,
        span: Span,
    ) -> Result<(), Unsupported> {
        let program = self.program;
        let missing = || Unsupported("the type does not have the function".to_owned());
        let name = program.short_name(iface_fn);
        let def = *fns.get(name).ok_or_else(missing)?;
        let wanted = program.iface_fn_sig(iface_fn).ok_or_else(missing)?;
        let sig = program.fn_sig(def).ok_or_else(missing)?;
        let self_ty = self_ty(program, def, iface_fn).ok_or_else(missing)?;
        let mut ty_args = Vec::with_capacity(sig.generics.params.len());
        for (param, generic) in sig.generics.params.iter_enumerated() {
            self.sorts.name_param(param, program.text(generic.name));
            ty_args.push(program.types().param(param));
        }
        let of_self = Rc::new(SelfFns {
            self_ty,
            fns: fns.clone(),
        });
        let mut params = Vec::with_capacity(wanted.params.len());
        for param in &wanted.params {
            let ty = subst(program, param.ty, &[self_ty]);
            let name = program.text(param.name).to_owned();
            let value = self.constant(&name, ty)?;
            self.inputs.push(super::Input {
                name,
                smt: value.clone(),
                ty,
                written: !self.holds_bytes(ty, &mut Vec::new()),
            });
            params.push((value, ty));
        }
        if let Some((body, contract)) = program.iface_requires_of(iface_fn) {
            let mut frame = self_frame(body, &of_self, &params);
            self.enter_contract(&mut frame, &params, contract, None)?;
        }
        // The functions among the arguments cross from the interface's types
        // to the function's own, which wraps them (D-3021).
        let given = program.iface_requires_of(iface_fn).map(|(_, c)| c);
        let takes = program.requires_of(def).map(|(_, c)| c);
        for (i, (_, ty)) in params.iter().enumerate() {
            let wraps = |contract: Option<&Contract>| {
                let refined = contract?.params.get(i)?.as_ref()?;
                refined.shape.wrap_part()
            };
            let (given, takes) = (wraps(given), wraps(takes));
            self.crosses(span, &Flow::Known(given), |encoder, have, goals| {
                encoder.fits(have, takes.as_ref(), *ty, goals)
            });
        }
        let ret = subst(program, wanted.ret, &[self_ty]);
        let Some(result) = self.call_named(def, &ty_args, &params, ret, span)? else {
            return Ok(());
        };
        if let Some((body, contract)) = program.iface_ensures_of(iface_fn) {
            let mut frame = self_frame(body, &of_self, &params);
            self.leave_contract(&mut frame, body.value, contract, &result, wanted.ret)?;
        }
        Ok(())
    }

    /// The call `id` of an interface's function with `args`, through a bound, a
    /// `dyn` value, or on `Self` in the interface's own contract. The clauses
    /// that its caller owes are proved, and those that the entry of the package
    /// has checked by the time the call returns are known (D-2995).
    pub(super) fn interface_call(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        callee: &Callee,
        args: &[(String, Ty)],
        ret: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let program = self.program;
        let (iface_fn, on_self) = if let Callee::Iface { iface_fn, dict } = callee {
            (*iface_fn, is_self(dict))
        } else if let Callee::Dyn { iface_fn } = callee {
            (*iface_fn, false)
        } else {
            return Err(Unsupported("a call of no interface".to_owned()));
        };
        if on_self && let Some(of_self) = &frame.of_self {
            let missing = || Unsupported("the type does not have the function".to_owned());
            let name = program.short_name(iface_fn);
            let def = *of_self.fns.get(name).ok_or_else(missing)?;
            let ty_args = self_args(program, def, iface_fn, of_self.self_ty).ok_or_else(missing)?;
            return self.call_named(def, &ty_args, args, ret, span);
        }
        if self.def_depth > 0 {
            return Err(Unsupported("a call through an interface".to_owned()));
        }
        let mut found = [None];
        if let Some(sig) = program.iface_fn_sig(iface_fn) {
            for (param, (_, ty)) in sig.params.iter().zip(args) {
                match_ty(program, param.ty, *ty, &mut found);
            }
            match_ty(program, sig.ret, ret, &mut found);
        }
        // An interface's function has `Self` in its signature.
        let [self_ty] = found;
        let self_ty = self_ty.unwrap_or(Ty::ERROR);
        // The package keeps these checks, so they are no line.
        let check = self.check.take();
        self.interface_requires(iface_fn, self_ty, args, span);
        self.check = check;
        if ret == Ty::NEVER {
            return Ok(None);
        }
        let result = self.unknown(program.short_name(iface_fn), ret)?;
        if !is_tail(frame.body, id) {
            self.interface_ensures(iface_fn, self_ty, args, &result, ret);
        }
        Ok(Some(result))
    }

    /// Proves what the interface's function `iface_fn` requires of `args`, then
    /// assumes it.
    fn interface_requires(
        &mut self,
        iface_fn: DefId,
        self_ty: Ty,
        args: &[(String, Ty)],
        span: Span,
    ) {
        let program = self.program;
        let name = program.short_name(iface_fn);
        let prove = |encoder: &mut Self, goal: Result<String, Unsupported>, what: &str| {
            encoder.obligation(
                Kind::Precondition,
                goal.clone(),
                span,
                format!("a precondition of `{name}` may fail{what}"),
                "this call may break it".to_owned(),
            );
            if let Ok(goal) = goal {
                encoder.assume(goal);
            }
        };
        if program.iface_wraps(iface_fn) {
            // The type's function may call what it gets with any argument its
            // own type allows, and the wrapper then fails (D-2904).
            let why = Unsupported("the interface wraps function values at a call".to_owned());
            prove(self, Err(why), "");
        }
        let Some((body, contract)) = program.iface_requires_of(iface_fn) else {
            return;
        };
        for (refined, (value, ty)) in contract.params.iter().zip(args) {
            let Some(refined) = refined else {
                continue;
            };
            let Some(shape) = refined.shape.check_part() else {
                continue;
            };
            let goal = self.holds(&shape, value, *ty, &[self_ty]);
            let what = format!(": `{}` is {}", refined.root, self.refine_text(&shape));
            prove(self, goal, &what);
        }
        let terms: Vec<String> = args.iter().map(|(v, _)| v.clone()).collect();
        for clause in &contract.requires {
            let goal = if self_uses(body, clause.cond).any() {
                Err(Unsupported(
                    "the clause calls a function of a type that is not known here".to_owned(),
                ))
            } else {
                self.clause(body, &terms, &[self_ty], None, clause.cond)
            };
            let text = body
                .expr(clause.cond)
                .map_or_else(String::new, |e| program.source(e.span));
            prove(self, goal, &format!(": `{text}`"));
        }
    }

    /// Assumes what the interface's function `iface_fn` ensures of `result`: the
    /// entry has checked it, or the pair is proved. A clause through `Self` says
    /// nothing where the type is unknown.
    fn interface_ensures(
        &mut self,
        iface_fn: DefId,
        self_ty: Ty,
        args: &[(String, Ty)],
        result: &str,
        ret: Ty,
    ) {
        let program = self.program;
        // A clause may have handed on a package without this entry (D-2999).
        if self.facts_of.handed.contains(&iface_fn) {
            return;
        }
        let Some((body, contract)) = program.iface_ensures_of(iface_fn) else {
            return;
        };
        let mut known = Vec::new();
        if let Some(shape) = contract.ret.as_ref().and_then(|r| r.shape.check_part())
            && let Ok(holds) = self.holds(&shape, result, ret, &[self_ty])
        {
            known.push(holds);
        }
        let terms: Vec<String> = args.iter().map(|(v, _)| v.clone()).collect();
        for clause in &contract.ensures {
            if self_uses(body, clause.cond).any() {
                continue;
            }
            let bind = Some((&clause.pat, result, ret));
            if let Ok(holds) = self.clause(body, &terms, &[self_ty], bind, clause.cond) {
                known.push(holds);
            }
        }
        if !known.is_empty() && !self.facts_of.is_verified(iface_fn.module) {
            self.assumed.insert(format!("`{}`", program.path(iface_fn)));
        }
        for holds in known {
            self.promise(&holds);
        }
    }
}

/// The scope of `body`, a check of an interface's function, for a type whose
/// functions are `of_self`: its parameters are the function's, and what follows
/// them no clause names.
fn self_frame<'p>(body: &'p Body, of_self: &Rc<SelfFns>, params: &[(String, Ty)]) -> Frame<'p> {
    let mut frame = Frame::new(body);
    frame.subst = vec![of_self.self_ty];
    frame.of_self = Some(Rc::clone(of_self));
    for (&local, (value, _)) in body.params.iter().zip(params) {
        frame.env.insert(local, value.clone());
    }
    frame
}
