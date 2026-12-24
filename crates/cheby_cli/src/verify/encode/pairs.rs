//! The pairs of a type and an interface (§13.14.4, D-2577): the proof that a
//! type's functions keep the interface's contract, and what is known of a call
//! through a bound or a `dyn` value.
//!
//! The proof of a pair takes any arguments that meet the interface's
//! `requires` clauses, which every package checks, and calls the type's
//! function (D-2994). What that function requires is proved from them, and what
//! the interface ensures from what the function does. A clause's calls on `Self`
//! are calls of the type's functions.
//!
//! The proof of a pair reads more than other proofs do (D-3046): a call through
//! the package of a known type as a call of its function, one through the package
//! of a bound or a tuple as an unknown function that keeps the interface's
//! clauses, and the calls that a recursive function makes of itself as ones that
//! keep them too, which is an induction over the shape of its arguments.

use std::collections::BTreeMap;
use std::rc::Rc;

use cheby_types::checks::{is_self, self_uses};
use cheby_types::thir::{Callee, Dict};

use super::flows::Flow;
use super::{
    Body, Contract, DefId, Encoder, ExprId, ExprKind, Fact, Facts, Frame, Kind, Level, Program,
    Span, Stated, Ty, TyKind, Unsupported, and, app, calls_itself, eq, implies, match_ty, subst,
    sym,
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

/// The pairs of the run, an interface and a type each, whose laws a proof asks
/// for, and whether they were proved by then (D-3044, D-3046).
pub(crate) type Laws = BTreeMap<(DefId, DefId), bool>;

/// The functions of a type that an interface's calls on `Self` reach.
#[derive(Clone, Debug)]
pub(crate) struct SelfFns {
    /// The type, with the type parameters of the function being proved.
    self_ty: Ty,
    /// The type's functions by their names: `None` for those of a package of
    /// which only the interface's clauses are known.
    fns: Option<BTreeMap<&'static str, DefId>>,
}

/// The pair whose proof is being stated.
#[derive(Clone, Debug)]
pub(super) struct PairProof {
    iface_fn: DefId,
    of_self: Rc<SelfFns>,
    /// The type's function that satisfies `iface_fn`.
    def: DefId,
    /// Whether the body of the function is being read, so that its calls of
    /// itself keep the interface's clauses.
    inducts: bool,
}

impl SelfFns {
    /// The type's functions, by their names, where they are known.
    pub(super) const fn fns(&self) -> Option<&BTreeMap<&'static str, DefId>> {
        self.fns.as_ref()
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

/// Whether `def`, a function of the type `ty`, has the signature of the
/// interface's function `iface_fn` with `ty` as `Self`.
#[must_use]
pub(crate) fn satisfies(program: &Program<'_>, def: DefId, iface_fn: DefId, ty: DefId) -> bool {
    let (Some(sig), Some(wanted)) = (program.fn_sig(def), program.iface_fn_sig(iface_fn)) else {
        return false;
    };
    let Some(found) = self_ty(program, def, iface_fn) else {
        return false;
    };
    let is_ty = matches!(program.kind(found), TyKind::Named { def, .. } if *def == ty);
    let of_self = |of: Ty| subst(program, of, &[found]);
    is_ty
        && sig.params.len() == wanted.params.len()
        && sig
            .params
            .iter()
            .zip(&wanted.params)
            .all(|(own, of)| own.ty == of_self(of.ty))
        && sig.ret == of_self(wanted.ret)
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
            fns: Some(fns.clone()),
        });
        self.proves = Some(PairProof {
            iface_fn,
            of_self: Rc::clone(&of_self),
            def,
            inducts: false,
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
        let vacuity = if let Some((body, contract)) = program.iface_requires_of(iface_fn) {
            let mut frame = self_frame(body, &of_self, &params);
            let mark = self.mark();
            self.enter_contract(&mut frame, &params, contract, None)?;
            // Said of the interface, whose clauses no type can mend, and so
            // not where the type itself has no value (D-3063).
            let at = program.item(iface_fn).and_then(|item| item.span);
            let tys: Vec<Ty> = params.iter().map(|&(_, ty)| ty).collect();
            let at = at.unwrap_or(span);
            self.arguments_exist(name, Some(contract), &tys, Some(mark), at)
        } else {
            None
        };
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
        // A function of std that reaches foreign code has no contract of its
        // own that says what the foreign function's does (D-3045).
        let is_std = program.is_whole_std() && !program.is_logical(def);
        if self.recurses_by_shape(def) || is_std && !self.calls_itself(def) {
            self.unfold(def, &ty_args, &params, &result, span);
        }
        if let Some((body, contract)) = program.iface_ensures_of(iface_fn) {
            let mut frame = self_frame(body, &of_self, &params);
            self.leave_contract(&mut frame, body.value, contract, &result, wanted.ret)?;
        }
        self.covered(vacuity);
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
            let Some(fns) = &of_self.fns else {
                let f = self.package_fn(iface_fn, of_self.self_ty)?;
                return Ok(Some(app(&f, &terms(args))));
            };
            let def = *fns.get(name).ok_or_else(missing)?;
            let ty_args = self_args(program, def, iface_fn, of_self.self_ty).ok_or_else(missing)?;
            return self.call_named(def, &ty_args, args, ret, span);
        }
        if self.proves.is_some()
            && let Callee::Iface { dict, .. } = callee
            && let Some(result) = self.packaged_call(frame, id, iface_fn, dict, args, ret, span)?
        {
            return Ok(Some(result));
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
        let mark = self.mark();
        let result = self.unknown(program.short_name(iface_fn), ret)?;
        let known = self.mark();
        if !is_tail(frame.body, id) {
            self.interface_ensures(iface_fn, self_ty, args, &result, ret);
        }
        self.promise_exists(mark, known, iface_fn, ret, span);
        Ok(Some(result))
    }

    /// The call `id` of `iface_fn` with `args` through `dict` in the proof of a
    /// pair (D-3046): `None` when that says no more than another proof does.
    #[expect(clippy::too_many_arguments, reason = "a call and where it is")]
    fn packaged_call(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        iface_fn: DefId,
        dict: &Dict,
        args: &[(String, Ty)],
        ret: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let program = self.program;
        let ty = match dict {
            // The function that the package of a known type holds.
            Dict::Impl { ty, .. } => {
                let ty = subst(program, *ty, &frame.subst);
                let TyKind::Named { def: named, .. } = program.kind(ty) else {
                    return Ok(None);
                };
                let name = program.item(iface_fn).map(|item| item.name);
                let Some(def) = name.and_then(|name| program.type_fn(*named, name)) else {
                    return Ok(None);
                };
                let Some(ty_args) = self_args(program, def, iface_fn, ty) else {
                    return Ok(None);
                };
                return self.call_named(def, &ty_args, args, ret, span);
            }
            // The package of a tuple calls those of its elements.
            Dict::Tuple { ty, .. } => *ty,
            // A tail call leaves the result unchecked (D-2552).
            Dict::Param { param, .. } if !is_tail(frame.body, id) => program.types().param(*param),
            Dict::Param { .. } | Dict::Embedded { .. } | Dict::Dyn { .. } => return Ok(None),
        };
        let ty = subst(program, ty, &frame.subst);
        if !self.keeps_law(iface_fn, ty) {
            return Ok(None);
        }
        let Ok(f) = self.package_fn(iface_fn, ty) else {
            return Ok(None);
        };
        let term = app(&f, &terms(args));
        if self.def_depth > 0 {
            return Ok(Some(term));
        }
        self.bind(program.short_name(iface_fn), ret, term).map(Some)
    }

    /// Whether the proof of a pair may suppose that the package of `ty` keeps
    /// the clauses of the interface that declares `iface_fn`: only where the pair
    /// of `ty` is proved, since a check of an unproved one does not run inside
    /// another check (D-2575, D-3044). The type parameter of a type of std stands
    /// for such a type, as the build counts std's line only for those.
    fn keeps_law(&mut self, iface_fn: DefId, ty: Ty) -> bool {
        let program = self.program;
        let parent = program.item(iface_fn).and_then(|item| item.parent);
        let Some(iface) = parent.map(|parent| DefId::new(iface_fn.module, parent)) else {
            return false;
        };
        match program.kind(ty) {
            TyKind::Named { def, args } => {
                // A line of std holds for the types whose pairs are proved.
                let of_std = program.input.holds_in_std(iface, *def);
                if (of_std || program.is_whole_std())
                    && !args.iter().all(|&arg| self.keeps_law(iface_fn, arg))
                {
                    return false;
                }
                let proved =
                    of_std || self.facts_of.pairs.get(&(iface, *def)) == Some(&Settled::Proved);
                if !of_std {
                    // The law is no more proved than that pair is (D-3050).
                    self.laws.insert((iface, *def), proved);
                }
                proved
            }
            TyKind::Tuple(elems) => elems.iter().all(|&elem| self.keeps_law(iface_fn, elem)),
            TyKind::Param(_) => program.is_whole_std(),
            TyKind::Fn { .. } | TyKind::Dyn { .. } | TyKind::Never | TyKind::Error => false,
        }
    }

    /// The function `iface_fn` of the package of `ty` in the logic, of which
    /// only the interface's `ensures` clauses are known ([`Self::keeps_law`]).
    ///
    /// Only an interface with a clause that calls the function on `Self` gives
    /// one. The build leaves such a clause out for a type whose function may
    /// reach foreign code (D-2864), so where the clause counts, equal arguments
    /// give equal results.
    fn package_fn(&mut self, iface_fn: DefId, ty: Ty) -> Result<String, Unsupported> {
        let program = self.program;
        let unknown = || Unsupported("a call through an interface".to_owned());
        let (body, contract) = program.iface_ensures_of(iface_fn).ok_or_else(unknown)?;
        let is_law = contract.ensures.iter().any(|clause| {
            let uses = self_uses(body, clause.cond);
            !uses.hands_on && uses.calls.contains(&iface_fn)
        });
        if !is_law || program.iface_requires_of(iface_fn).is_some() {
            return Err(unknown());
        }
        let path = format!("{} of {}", program.path(iface_fn), self.sorts.display(ty));
        let of_self = SelfFns {
            self_ty: ty,
            fns: None,
        };
        self.lawful(&path, iface_fn, of_self)
    }

    /// The function `def` with `ty_args` in the logic, where the proof of a
    /// pair knows more of it than another proof does (D-3046): the type's own
    /// generic function as its definition, and one of std whose pair std's
    /// proof file has as an unknown function that keeps the clauses.
    pub(super) fn paired_fn(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
    ) -> Result<Option<String>, Unsupported> {
        let program = self.program;
        let Some(proof) = self.proves.clone() else {
            return Ok(None);
        };
        // A function without a bound is a definition already.
        let reach = program.fn_sig(def).and_then(|sig| sig.reach.as_deref());
        if !reach.is_some_and(|reach| {
            reach.foreign.is_none() && reach.calls.is_empty() && !reach.bounds.is_empty()
        }) {
            return Ok(None);
        }
        if proof.def == def {
            return self.logic_fn(def, ty_args).map(Some);
        }
        let (iface_fn, name) = (proof.iface_fn, program.short_name(def));
        if name != program.short_name(iface_fn) {
            return Ok(None);
        }
        let Some(ty) = self_ty(program, def, iface_fn) else {
            return Ok(None);
        };
        let TyKind::Named { def: named, .. } = program.kind(ty) else {
            return Ok(None);
        };
        let iface = program.item(iface_fn).and_then(|item| item.parent);
        let iface = iface.map(|parent| DefId::new(iface_fn.module, parent));
        let own = program.item(def).map(|item| item.name);
        if !iface.is_some_and(|iface| program.input.holds_in_std(iface, *named))
            || own.and_then(|own| program.type_fn(*named, own)) != Some(def)
        {
            return Ok(None);
        }
        let self_ty = subst(program, ty, ty_args);
        if !self.keeps_law(iface_fn, self_ty) {
            return Ok(None);
        }
        let of_self = SelfFns {
            self_ty,
            fns: Some(BTreeMap::from([(name, def)])),
        };
        let path = self.logic_name(def, ty_args);
        self.lawful(&path, iface_fn, of_self).map(Some)
    }

    /// The unknown function `path` in the logic, that of `of_self` for
    /// `iface_fn`, which keeps the interface's `ensures` clauses for the
    /// arguments that a program can have and the interface allows.
    fn lawful(
        &mut self,
        path: &str,
        iface_fn: DefId,
        of_self: SelfFns,
    ) -> Result<String, Unsupported> {
        let program = self.program;
        let name = sym(path);
        if self.logic.contains_key(&name) {
            return Ok(name);
        }
        let unknown = || Unsupported(format!("no signature of `{path}`"));
        let sig = program.iface_fn_sig(iface_fn).ok_or_else(unknown)?;
        let (body, contract) = program.iface_ensures_of(iface_fn).ok_or_else(unknown)?;
        let mut formals = Vec::with_capacity(sig.params.len());
        let mut sorts = Vec::with_capacity(sig.params.len());
        for (i, param) in sig.params.iter().enumerate() {
            let ty = subst(program, param.ty, &[of_self.self_ty]);
            sorts.push(self.sorts.sort(ty)?);
            formals.push((sym(&format!("{path}.{i}")), ty));
        }
        let ret = subst(program, sig.ret, &[of_self.self_ty]);
        let ret_sort = self.sorts.sort(ret)?;
        let name = self.opaque(name, &sorts, &ret_sort)?;
        let result = app(&name, &terms(&formals));
        let around: Vec<String> = formals
            .iter()
            .zip(&sorts)
            .map(|((formal, _), sort)| format!("({formal} {sort})"))
            .collect();
        let of_self = Rc::new(of_self);
        // The pair is proved for the arguments that a program can have and
        // that the interface allows (D-3090).
        let Ok(allowed) = self.allowed(&of_self, iface_fn, &formals) else {
            return Ok(name);
        };
        let mut given: Vec<String> = Vec::new();
        for (formal, ty) in &formals {
            // What a condition says of a value may be more than the logic
            // states, and then nothing says which values the law is of.
            if !self.plainly_valid(*ty, &mut Vec::new()) {
                return Ok(name);
            }
            let pred = self.valid_pred(*ty);
            given.extend(pred.map(|pred| app(&pred, std::slice::from_ref(formal))));
        }
        given.extend((allowed != "true").then_some(allowed));
        let given = and(&given);
        for holds in self.keeps(&of_self, (body, contract), &formals, &result, ret) {
            self.facts.push(Fact::always(format!(
                "(forall ({}) (! {} :pattern ({result})))",
                around.join(" "),
                implies(&given, &holds)
            )));
        }
        Ok(name)
    }

    /// The `ensures` clauses of an interface, in its check `(body, contract)`,
    /// of `result`, which the function of `of_self` gives for `args`: those
    /// that the logic can state.
    fn keeps(
        &mut self,
        of_self: &Rc<SelfFns>,
        (body, contract): (&'p Body, &'p Contract),
        args: &[(String, Ty)],
        result: &str,
        ret: Ty,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for clause in &contract.ensures {
            let mut frame = self_frame(body, of_self, args);
            let holds = self.closed_term(|encoder| {
                encoder.bind_pat(&mut frame, &clause.pat, result, ret)?;
                encoder.expr(&mut frame, clause.cond)
            });
            out.extend(holds);
        }
        out
    }

    fn calls_itself(&self, def: DefId) -> bool {
        let body = self.program.fn_def(def).and_then(|f| f.body.as_ref());
        body.is_some_and(|body| calls_itself(body, def))
    }

    /// Whether the recursion of `def`, the function of the pair being proved,
    /// follows the shape of its arguments, so that an induction over them may
    /// assume what is proved of the calls that it makes of itself.
    fn recurses_by_shape(&self, def: DefId) -> bool {
        let Some(body) = self.program.fn_def(def).and_then(|f| f.body.as_ref()) else {
            return false;
        };
        calls_itself(body, def) && self.facts_of.ends_by_shape(self.program, def)
    }

    /// Reads the body of `def` for `args`, whose result is `result`: with that
    /// come the facts of its calls of itself ([`Self::kept_by_induction`]).
    /// What the body itself needs is stated where the function is proved.
    fn unfold(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        args: &[(String, Ty)],
        result: &str,
        span: Span,
    ) {
        let inducts = |encoder: &mut Self, on: bool| {
            if let Some(proof) = &mut encoder.proves {
                proof.inducts = on;
            }
        };
        let stated = self.pending.len();
        inducts(self, true);
        let value = self.read_body(def, ty_args, args, &[], &[], span);
        inducts(self, false);
        self.pending.truncate(stated);
        if let Ok(Some(value)) = value {
            self.fact(&eq(result, &value));
        }
    }

    /// While the body of the pair's function is read, assumes the interface's
    /// clauses of `result`, what the function gives for the smaller `args`.
    pub(super) fn kept_by_induction(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        args: &[(String, Ty)],
        result: &str,
        ret: Ty,
    ) {
        let program = self.program;
        let Some(proof) = self.proves.clone().filter(|p| p.inducts && p.def == def) else {
            return;
        };
        // The clauses are proved for the function's own type parameters.
        let own = |(i, &ty): (usize, &Ty)| matches!(program.kind(ty), TyKind::Param(p) if usize::try_from(p.as_u32()).ok() == Some(i));
        if !ty_args.iter().enumerate().all(own) {
            return;
        }
        let Some(check) = program.iface_ensures_of(proof.iface_fn) else {
            return;
        };
        // The pair promises something only where the interface allows the
        // call, and the function may call itself with other arguments (D-3090).
        let Ok(allowed) = self.allowed(&proof.of_self, proof.iface_fn, args) else {
            return;
        };
        for holds in self.keeps(&proof.of_self, check, args, result, ret) {
            self.fact(&implies(&allowed, &holds));
        }
    }

    /// The condition under which the interface allows a call of `iface_fn` with
    /// `args`: its `requires` clauses and the refined aliases of its
    /// parameters.
    ///
    /// # Errors
    ///
    /// Where the logic cannot state one of them.
    fn allowed(
        &mut self,
        of_self: &Rc<SelfFns>,
        iface_fn: DefId,
        args: &[(String, Ty)],
    ) -> Result<String, Unsupported> {
        let program = self.program;
        if program.iface_wraps(iface_fn) {
            return Err(Unsupported(
                "the interface wraps function values at a call".to_owned(),
            ));
        }
        let Some((body, contract)) = program.iface_requires_of(iface_fn) else {
            return Ok("true".to_owned());
        };
        let mut parts = Vec::new();
        for (refined, (value, ty)) in contract.params.iter().zip(args) {
            if let Some(shape) = refined.as_ref().and_then(|r| r.shape.check_part()) {
                parts.push(self.holds(&shape, value, *ty, &[of_self.self_ty])?);
            }
        }
        for clause in &contract.requires {
            let mut frame = self_frame(body, of_self, args);
            parts.push(self.closed_term(|encoder| encoder.expr(&mut frame, clause.cond))?);
        }
        Ok(and(&parts))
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
    pub(super) fn interface_ensures(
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

/// The terms of `args`.
fn terms(args: &[(String, Ty)]) -> Vec<String> {
    args.iter().map(|(term, _)| term.clone()).collect()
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
