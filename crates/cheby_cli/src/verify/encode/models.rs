//! How the prover reads a call of a modelled function of std (D-2544,
//! D-2545): [`super::super::std_models`] says which functions have a model
//! and of which kind, and this module states them.
//!
//! - A function read as its own body is evaluated where it is called, with
//!   the functions passed to it in place of its parameters. Such a function
//!   calls each of them at most once, so what is proved in a closure's body
//!   is proved of the one value it gets.
//! - A function that calls its argument for each element of a collection is
//!   proved once, for an element about which only that is known. An
//!   accumulator has the refined alias of its parameter: it is proved of the
//!   first one, and of what each call returns, so every call gets a value
//!   that meets it, and so does the result (D-2937).
//! - What the result holds is stated with the function's result as a term,
//!   when the solver can evaluate the function as a closed term, and with the
//!   `ensures` clauses and the refined alias of its return type. A function
//!   with effects is no closed term, so nothing it returned is ever read as
//!   the value of another call (D-2939).
//! - A run past the call knows that the function returned for each element that
//!   it got: that it is past the checks of its body, and that its calls kept
//!   what they promise (D-3098).
//!
//! The contents of a `Map` and a `Set` are unknown functions of the value
//! (D-2936): `has` is what `has_key` and `contains` return, `at` is the value at a
//! key, `stored` holds for the keys or elements that the value holds
//! themselves, and `size` is its size. `stored` and `has` are one function where
//! `==` is the solver's equality, and two where equal keys can differ, as
//! `0.0` and `-0.0` do. Nothing says in which order the contents come.

use std::cell::Cell;
use std::rc::Rc;

use super::super::program::Program;
use super::super::std_models::{Arith, Calls, Facts, Model, Outcome, Over, Passes, Term};
use super::flows::{Crossing, Flow};
use super::vacuity::Mark;
use super::{
    Contract, DefId, Encoder, ExprId, ExprKind, Fact, Frame, FxHashMap, Kind, Level, LocalFn,
    Logic, Refine, SortKind, Span, Target, Ty, TyKind, Unsupported, Withheld, and, app, builtin,
    eq, given_fns, implies, ite, not, or, smt, subst, sym, type_args,
};
use cheby_types::thir::{self, Check};

/// A function passed to a modelled function: the expression, which is
/// evaluated where the function is called, in the scope that wrote it.
#[derive(Clone, Debug)]
pub(super) struct Passed<'p> {
    frame: Frame<'p>,
    at: ExprId,
    span: Span,
    /// What its own parameters are, by what the callee passes (D-2546).
    given: Option<Vec<Flow>>,
    /// What it accepts.
    flow: Flow,
    /// The body of std that wrote it, if one did.
    inlined: Option<Inlined>,
    /// Whether what its body states was stated, at a call.
    stated: Rc<Cell<bool>>,
}

/// The body of a std function that is read in place of its call.
#[derive(Clone, Debug)]
pub(super) struct Inlined {
    /// The function's path.
    pub(super) name: String,
    /// The call, where the obligations of the body are reported.
    pub(super) span: Span,
}

/// An argument of a function that is passed on: the value, its type and what
/// the function values in it accept.
type Argument = (String, Ty, Flow);

/// What a [`Passed`] is.
enum Function<'p> {
    Closure {
        params: &'p [thir::Param],
        body: ExprId,
    },
    Named {
        def: DefId,
        ty_args: Vec<Ty>,
    },
    Local(LocalFn<'p>),
    /// A value that holds a function.
    Value,
}

/// A call of a higher-order function.
struct Site<'a, 'p> {
    name: &'a str,
    calls: Calls,
    args: &'a [(String, Ty)],
    f: &'a Passed<'p>,
    /// The parameters of the function passed.
    params: Vec<Ty>,
    /// The type of what the function passed returns.
    returns: Ty,
    /// The type of the call.
    ty: Ty,
}

/// What a run knows once the function passed to a call of std returned: the
/// checks that the function is past, and what its own calls kept (D-3098).
struct Returned {
    /// The constants that stand for the function's arguments.
    args: Vec<String>,
    /// The terms that hold, without another constant of the function's body.
    holds: Vec<String>,
    /// Whether more is known that no such term says.
    more: bool,
}

/// The unknown functions that stand for the contents of a map or a set.
#[derive(Clone, Debug)]
struct Contents {
    sort: String,
    key: Ty,
    has: String,
    /// The value at a key; `None` for a set.
    at: Option<String>,
    stored: String,
    size: String,
    /// Whether `==` on the keys is the solver's equality.
    exact: bool,
}

impl Contents {
    fn has(&self, m: &str, key: &str) -> String {
        format!("({} {m} {key})", self.has)
    }

    fn stored(&self, m: &str, key: &str) -> String {
        format!("({} {m} {key})", self.stored)
    }

    fn at(&self, m: &str, key: &str) -> String {
        self.at
            .as_ref()
            .map_or_else(|| key.to_owned(), |at| format!("({at} {m} {key})"))
    }

    fn size(&self, m: &str) -> String {
        format!("({} {m})", self.size)
    }

    /// The element of `m` stored as `key`, as the arguments a function gets.
    fn element(&self, m: &str, key: &str) -> Vec<String> {
        if self.at.is_some() {
            vec![key.to_owned(), self.at(m, key)]
        } else {
            vec![key.to_owned()]
        }
    }
}

/// `0 <= i < len`.
fn within(i: &str, len: &str) -> String {
    format!("(and (<= 0 {i}) (< {i} {len}))")
}

fn len(xs: &str) -> String {
    format!("(seq.len {xs})")
}

fn nth(xs: &str, i: &str) -> String {
    format!("(seq.nth {xs} {i})")
}

fn unit(x: &str) -> String {
    format!("(seq.unit {x})")
}

/// `0` for a negative number, the number otherwise.
fn at_least_zero(n: &str) -> String {
    format!("(ite (< {n} 0) 0 {n})")
}

/// `(forall ((var sort)) body)`, instantiated for the terms of `patterns`.
fn forall(var: &str, sort: &str, body: &str, patterns: &[String]) -> String {
    if patterns.is_empty() {
        return format!("(forall (({var} {sort})) {body})");
    }
    let patterns: Vec<String> = patterns.iter().map(|p| format!(":pattern ({p})")).collect();
    format!(
        "(forall (({var} {sort})) (! {body} {}))",
        patterns.join(" ")
    )
}

/// Whether the arithmetic of `def`, a function of std, may overflow, by the
/// types of its signature. The report does not name `io::println`.
pub(crate) fn may_overflow(program: &Program<'_>, def: DefId) -> bool {
    program.fn_sig(def).is_none_or(|sig| {
        sig.generics.params.iter().any(|p| !p.bounds.is_empty())
            || sig
                .params
                .iter()
                .map(|p| p.ty)
                .chain([sig.ret])
                .any(|ty| may_count(program, ty))
    })
}

/// Whether a value of `ty` may be a number whose arithmetic overflows.
fn may_count(program: &Program<'_>, ty: Ty) -> bool {
    const PLAIN: [DefId; 7] = [
        builtin::STRING,
        builtin::BOOL,
        builtin::FLOAT,
        builtin::F32,
        builtin::NIL_TY,
        builtin::NEVER,
        builtin::ORDER,
    ];
    const HOLDERS: [DefId; 5] = [
        builtin::LIST,
        builtin::OPTION,
        builtin::RESULT,
        builtin::MAP,
        builtin::SET,
    ];
    match program.kind(ty) {
        TyKind::Named { def, args } if HOLDERS.contains(def) => {
            args.iter().any(|&arg| may_count(program, arg))
        }
        TyKind::Named { def, .. } => !PLAIN.contains(def),
        TyKind::Tuple(elems) => elems.iter().any(|&elem| may_count(program, elem)),
        TyKind::Fn { params, ret } => params.iter().chain([ret]).any(|&ty| may_count(program, ty)),
        TyKind::Dyn { .. } | TyKind::Error => true,
        TyKind::Param(_) | TyKind::Never => false,
    }
}

impl<'p> Encoder<'p> {
    /// The model of `def`: `None` for a function of a verified module, and for
    /// one of std that has none.
    pub(super) fn model(&self, def: DefId) -> Option<Model> {
        if self.facts_of.verified.contains(&def.module) {
            return None;
        }
        super::super::std_models::model(&self.program.path(def))
    }

    /// Whether `def` takes a function: a parameter's declared type is a
    /// function type.
    pub(super) fn is_higher_order(&self, def: DefId) -> bool {
        self.program.fn_sig(def).is_some_and(|sig| {
            sig.params
                .iter()
                .any(|p| matches!(self.program.kind(p.ty), TyKind::Fn { .. }))
        })
    }

    /// Records a call of `def`, a function of std without a model, whose
    /// arithmetic the strict level assumes not to overflow (D-2544).
    pub(super) fn assume_no_overflow(&mut self, def: DefId) {
        if self.def_depth > 0 || !matches!(self.level, Level::Strict(_)) {
            return;
        }
        let path = self.program.path(def);
        if path.starts_with("std::") && may_overflow(self.program, def) {
            self.unchecked.insert(path);
        }
    }

    // The functions passed.

    /// The function that the argument `arg` is, `None` when it never produces
    /// a value. A closure and a function by name are not evaluated here: what
    /// they are called with is known only at the calls.
    pub(super) fn passed(
        &mut self,
        frame: &mut Frame<'p>,
        arg: ExprId,
        given: Option<Vec<Flow>>,
    ) -> Result<Option<Rc<Passed<'p>>>, Unsupported> {
        let expr = frame.expr(arg)?;
        let program = self.program;
        if let ExprKind::Local(local) | ExprKind::SelfRef { local } = &expr.kind
            && let Some(found) = frame.passed.get(local)
        {
            return Ok(Some(Rc::clone(found)));
        }
        if let ExprKind::FnRef { .. } = &expr.kind {
            // Its clauses are proved at the model's calls (D-2958).
            for given in given_fns(&expr.kind) {
                self.handed(given, expr.span);
            }
        } else if let ExprKind::Local(local) | ExprKind::SelfRef { local } = &expr.kind
            && let Some(local_fn) = frame.local_fns.get(local).copied()
        {
            let name = frame
                .body
                .local(*local)
                .map_or("?", |l| program.text(l.name));
            self.requires_value(name, local_fn.contract, expr.span);
        } else if !matches!(expr.kind, ExprKind::Closure { .. }) && self.expr(frame, arg)?.is_none()
        {
            return Ok(None);
        }
        Ok(Some(Rc::new(Passed {
            flow: self.flow(frame, arg),
            frame: frame.clone(),
            at: arg,
            span: expr.span,
            given,
            inlined: self.inlined.clone(),
            stated: Rc::new(Cell::new(false)),
        })))
    }

    fn function(&self, f: &Passed<'p>) -> Result<Function<'p>, Unsupported> {
        let kind = &f.frame.expr(f.at)?.kind;
        if let ExprKind::Closure { params, body } = kind {
            return Ok(Function::Closure {
                params,
                body: *body,
            });
        }
        if let ExprKind::FnRef { def, ty_args, .. } = kind {
            return Ok(Function::Named {
                def: *def,
                ty_args: ty_args
                    .iter()
                    .map(|&t| subst(self.program, t, &f.frame.subst))
                    .collect(),
            });
        }
        if let ExprKind::Local(local) | ExprKind::SelfRef { local } = kind
            && let Some(&local_fn) = f.frame.local_fns.get(local)
        {
            return Ok(Function::Local(local_fn));
        }
        Ok(Function::Value)
    }

    /// Calls `f` with `args`: `None` when it never returns. `invariant` says that
    /// the refined alias of the first parameter is assumed, since the caller
    /// proves it of every value that gets there.
    pub(super) fn apply(
        &mut self,
        f: &Passed<'p>,
        args: &[Argument],
        invariant: bool,
    ) -> Result<Option<String>, Unsupported> {
        if self.def_depth == 0 {
            f.stated.set(true);
        }
        // What the function's own code states is reported there.
        let outer = std::mem::replace(&mut self.inlined, f.inlined.clone());
        let check = self.check.take();
        let result = self.apply_here(f, args, invariant);
        self.check = check;
        self.inlined = outer;
        result
    }

    fn apply_here(
        &mut self,
        f: &Passed<'p>,
        args: &[Argument],
        invariant: bool,
    ) -> Result<Option<String>, Unsupported> {
        let mut frame = f.frame.clone();
        let ty = subst(self.program, frame.expr(f.at)?.ty, &frame.subst);
        let TyKind::Fn { ret, .. } = self.program.kind(ty) else {
            return Err(Unsupported(
                "a call of a value that is no function".to_owned(),
            ));
        };
        let values: Vec<(String, Ty)> = args.iter().map(|(v, t, _)| (v.clone(), *t)).collect();
        match self.function(f)? {
            Function::Closure { params, body } => {
                for (i, (param, (value, ty, flow))) in params.iter().zip(args).enumerate() {
                    self.closure_param(
                        &mut frame,
                        (f.at, i),
                        param,
                        (value, *ty),
                        flow,
                        invariant && i == 0,
                    )?;
                }
                self.expr(&mut frame, body)
            }
            Function::Named { def, ty_args } => {
                if self.def_depth > 0 {
                    // A definition that passes itself on is recursion that no
                    // measure covers.
                    let name = sym(&self.logic_name(def, &ty_args));
                    if self.logic.get(&name) == Some(&Logic::Defining) {
                        return Err(Unsupported(
                            "a function that is passed to a call in its own definition".to_owned(),
                        ));
                    }
                }
                self.call_named(def, &ty_args, &values, *ret, f.span)
            }
            Function::Local(local_fn) => {
                self.barred = has_requires(local_fn.contract);
                self.call_local(&frame, local_fn, &values, *ret, f.span)
            }
            Function::Value => self.call_value(&f.flow, &values, *ret, f.span),
        }
    }

    /// The closure at `at`, whose body is stated where it is written, as what
    /// a `let` binds: its calls read their results from its body (D-3052).
    pub(super) fn bound_closure(&self, frame: &Frame<'p>, at: ExprId, span: Span) -> Passed<'p> {
        Passed {
            frame: frame.clone(),
            at,
            span,
            given: None,
            flow: Flow::Known(None),
            inlined: self.inlined.clone(),
            stated: Rc::new(Cell::new(true)),
        }
    }

    /// The value of `f` called with `args` as a closed term: `None` when it has
    /// effects, or needs what the encoding does not state.
    pub(super) fn closed(&mut self, f: &Passed<'p>, args: &[(String, Ty)]) -> Option<String> {
        let args: Vec<Argument> = args
            .iter()
            .map(|(v, t)| (v.clone(), *t, Flow::Known(None)))
            .collect();
        self.closed_term(|encoder| encoder.apply(f, &args, false))
            .ok()
    }

    /// What every result `value` of `f` called with `args` meets: the `ensures`
    /// clauses and the refined alias of the return type.
    fn returned_facts(
        &mut self,
        f: &Passed<'p>,
        args: &[(String, Ty)],
        value: &str,
        ty: Ty,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let program = self.program;
        if let Some(clause) = &self.clause {
            // Nothing says so of a function that a condition passes on, unless
            // it is proved (D-3050).
            if clause.broken.is_empty() {
                self.leans.extend(&clause.leans);
            } else if self.withheld != Withheld::LetIn {
                self.withheld = Withheld::LeftOut;
                return out;
            }
        }
        match self.function(f) {
            Ok(Function::Named { def, ty_args }) => {
                let Some((body, contract)) = program.ensures_of(def) else {
                    return out;
                };
                let terms: Vec<String> = args.iter().map(|(v, _)| v.clone()).collect();
                if let Some(shape) = contract.ret.as_ref().and_then(|r| r.shape.check_part())
                    && let Ok(holds) = self.holds(&shape, value, ty, &[])
                {
                    out.push(holds);
                }
                for clause in &contract.ensures {
                    if let Ok(holds) = self.clause(
                        body,
                        &terms,
                        &ty_args,
                        Some((&clause.pat, value, ty)),
                        clause.cond,
                    ) {
                        out.push(holds);
                    }
                }
                if !out.is_empty() {
                    self.rests_on_contract(def);
                }
            }
            Ok(Function::Local(local_fn)) => {
                if let Some(shape) = local_fn
                    .contract
                    .and_then(|c| c.ret.as_ref())
                    .and_then(|r| r.shape.check_part())
                    && let Ok(holds) = self.holds(&shape, value, ty, &[])
                {
                    out.push(holds);
                }
            }
            Ok(Function::Closure { body, .. }) => {
                if let Some(shape) = written_result(&f.frame, body)
                    && let Ok(holds) = self.holds(&shape, value, ty, &[])
                {
                    out.push(holds);
                }
            }
            Ok(Function::Value) | Err(_) => {}
        }
        out
    }

    /// The refined alias that the first parameter of `f` is written with.
    fn accumulator(&self, f: &Passed<'p>) -> Option<Refine> {
        let shape = match self.function(f).ok()? {
            Function::Closure { params, .. } => {
                params.first()?.refine.as_ref().map(|r| r.shape.clone())
            }
            Function::Named { def, .. } => {
                let (_, contract) = self.program.requires_of(def)?;
                contract.params.first()?.as_ref().map(|r| r.shape.clone())
            }
            Function::Local(local_fn) => {
                let refined = local_fn.contract?.params.first()?.as_ref();
                refined.map(|r| r.shape.clone())
            }
            Function::Value => match &f.flow {
                Flow::Known(Some(Refine::Fn(params))) => params.first()?.clone(),
                Flow::Known(_) | Flow::Unknown => None,
            },
        }?;
        shape.check_part().filter(Refine::checks_value)
    }

    // The calls.

    /// A call of the modelled function `def` that takes functions.
    #[expect(clippy::too_many_arguments, reason = "the parts of the call")]
    pub(super) fn call_higher(
        &mut self,
        frame: &mut Frame<'p>,
        def: DefId,
        model: Model,
        args: &[ExprId],
        crossing: &Crossing<'_>,
        ty: Ty,
        span: Span,
        id: ExprId,
    ) -> Result<Option<String>, Unsupported> {
        let mut passed = vec![None; args.len()];
        let order: Vec<usize> = (0..args.len()).collect();
        let Some(values) =
            self.arguments_passing(frame, args, &order, crossing, Some(&mut passed))?
        else {
            return Ok(None);
        };
        self.at(Check::Requires(id));
        let result = match model {
            Model::Body => {
                let flows: Vec<Flow> = args.iter().map(|&a| self.flow(frame, a)).collect();
                self.read_body(def, crossing.ty_args, &values, &flows, &passed, span)?
            }
            Model::Calls(calls) => {
                self.compares(def, crossing.ty_args, span);
                let Some((f, at)) = passed
                    .iter()
                    .flatten()
                    .next()
                    .zip(passed.iter().position(Option::is_some))
                else {
                    return Err(Unsupported("a modelled call without a function".to_owned()));
                };
                let declared = crossing.declared.get(at).copied().unwrap_or(Ty::ERROR);
                let declared = subst(self.program, declared, crossing.ty_args);
                let TyKind::Fn { params, ret } = self.program.kind(declared) else {
                    return Err(Unsupported("a modelled call without a function".to_owned()));
                };
                let site = Site {
                    name: self.program.short_name(def),
                    calls,
                    args: &values,
                    f,
                    params: params.to_vec(),
                    returns: *ret,
                    ty,
                };
                self.call_each(&site)?
            }
            Model::Checked(_) | Model::Wrapping(_) | Model::Term(_) | Model::Facts(_) => {
                return Err(Unsupported(
                    "a function without a model of its calls".to_owned(),
                ));
            }
        };
        for f in passed.iter().flatten() {
            self.state_uncalled(f)?;
        }
        if self.def_depth == 0
            && let Some(result) = &result
            && let Some(pred) = self.valid_pred(ty)
        {
            self.meets_type(&app(&pred, std::slice::from_ref(result)), ty);
        }
        Ok(result)
    }

    /// A closure that no path called, whose body is proved all the same, for
    /// any argument (D-2350).
    fn state_uncalled(&mut self, f: &Passed<'p>) -> Result<(), Unsupported> {
        if self.def_depth > 0 || f.stated.get() {
            return Ok(());
        }
        let outer = std::mem::replace(&mut self.inlined, f.inlined.clone());
        let mut frame = f.frame.clone();
        let kind = &frame.expr(f.at)?.kind;
        let result = if let ExprKind::Closure { params, body } = kind {
            self.closure(&frame, f.at, params, *body, f.given.as_deref())
        } else if matches!(kind, ExprKind::FnRef { .. } | ExprKind::Local(_)) {
            self.crossing.clone_from(&f.given);
            self.expr(&mut frame, f.at).map(|_| ())
        } else {
            Ok(())
        };
        self.crossing = None;
        self.inlined = outer;
        result
    }

    /// Evaluates the body of the std function `def` in place of a call with
    /// `values` at `span`.
    pub(super) fn read_body(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        values: &[(String, Ty)],
        flows: &[Flow],
        passed: &[Option<Rc<Passed<'p>>>],
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let body = self
            .program
            .fn_def(def)
            .and_then(|f| f.body.as_ref())
            .ok_or_else(|| Unsupported("a function of std without a body".to_owned()))?;
        let mut frame = Frame::new(body);
        frame.subst = ty_args.to_vec();
        for (i, (&local, (value, ty))) in body.params.iter().zip(values).enumerate() {
            frame
                .flows
                .insert(local, flows.get(i).cloned().unwrap_or(Flow::Unknown));
            if let Some(f) = passed.get(i).cloned().flatten() {
                frame.passed.insert(local, f);
                continue;
            }
            let value = if self.def_depth == 0 && value.starts_with('(') {
                self.bind("given", *ty, value.clone())?
            } else {
                value.clone()
            };
            frame.env.insert(local, value);
        }
        let value = match body.expr(body.value).map(|e| &e.kind) {
            Some(ExprKind::Contracted { body: inner, .. }) => *inner,
            _ => body.value,
        };
        // A body that another body calls is reported at the outer call.
        let outer = self.inlined.clone();
        if outer.is_none() {
            self.inlined = Some(Inlined {
                name: self.program.path(def),
                span,
            });
        }
        let check = self.check.take();
        let result = self.expr(&mut frame, value);
        self.check = check;
        self.inlined = outer;
        result
    }

    /// The value of a first-order function with the model `model`, once its
    /// precondition is proved: `None` when the model says only facts of a
    /// result that is read as any other function's.
    pub(super) fn model_value(
        &mut self,
        model: Model,
        args: &[(String, Ty)],
        ret: Ty,
        span: Span,
    ) -> Result<Option<String>, Unsupported> {
        let terms: Vec<&str> = args.iter().map(|(v, _)| v.as_str()).collect();
        let first = args.first().map_or(Ty::ERROR, |(_, t)| *t);
        match model {
            Model::Checked(arith) => self.checked(arith, &terms, ret, span).map(Some),
            Model::Wrapping(arith) => self.wrapping(arith, &terms, ret, span).map(Some),
            Model::Term(term) => self.term(term, &terms, first, ret).map(Some),
            Model::Body | Model::Facts(_) | Model::Calls(_) => Ok(None),
        }
    }

    // Higher-order functions.

    /// A call that passes elements of a collection to a function.
    fn call_each(&mut self, site: &Site<'_, 'p>) -> Result<Option<String>, Unsupported> {
        if self.def_depth > 0 {
            // A contract may ask of every element, and no more: another
            // result is no term.
            let every = if site.calls.result == Outcome::All {
                self.every_element(site, false)?
            } else if site.calls.result == Outcome::Any {
                self.every_element(site, true)?.map(|t| not(&t))
            } else {
                None
            };
            return every.map(Some).ok_or_else(|| {
                Unsupported(format!("`{}` with this function in a contract", site.name))
            });
        }
        if site.calls.passes == Passes::AtKey {
            return self.upsert(site);
        }
        let invariant = if site.calls.passes == Passes::Accumulator {
            self.accumulator(site.f)
        } else {
            None
        };
        if let Some(shape) = &invariant {
            self.accumulator_check(
                site,
                shape,
                site.args.get(1).map(|(v, _)| v.clone()).as_deref(),
                "the first accumulator",
            )?;
        }
        // The function is proved once, for any element.
        let save = self.pc.len();
        let entered = self.constant("enter", Ty::BOOL)?;
        let args = self.args.len();
        self.args.push(entered.clone());
        self.enter(entered);
        self.closure_depth = self.closure_depth.saturating_add(1);
        let result = self.any_call(site, invariant.as_ref());
        self.closure_depth = self.closure_depth.saturating_sub(1);
        self.args.truncate(args);
        self.pc.truncate(save);
        let returned = result?;
        let r = self.outcome(site, invariant.as_ref())?;
        self.past_calls(site, &returned, &r)?;
        Ok(Some(r))
    }

    /// Proves the function of `site` for one of the calls that it gets.
    fn any_call(
        &mut self,
        site: &Site<'_, 'p>,
        invariant: Option<&Refine>,
    ) -> Result<Returned, Unsupported> {
        let mut values = Vec::new();
        for &param in &site.params {
            let value = self.constant("arg", param)?;
            self.args.push(value.clone());
            values.push(value);
        }
        let elements = match site.calls.passes {
            Passes::Accumulator => values.get(1..).unwrap_or_default(),
            Passes::Element | Passes::TwoElements | Passes::AtKey => values.as_slice(),
        };
        // An element of a map is a key and a value.
        let at_a_time = if site.calls.over == Over::Map { 2 } else { 1 };
        for element in elements.chunks(at_a_time) {
            let member = self.member(site, element)?;
            self.enter(member);
        }
        if let Some(shape) = invariant
            && let Some(acc) = values.first()
            && let Some(&ty) = site.params.first()
            && let Ok(holds) = self.holds(shape, acc, ty, &[])
        {
            self.assume(holds);
        }
        let (start, decls) = (self.mark(), self.decls.len());
        let constants = values.clone();
        let given = site.f.given.as_deref().unwrap_or_default();
        let args: Vec<Argument> = values
            .into_iter()
            .zip(&site.params)
            .enumerate()
            .map(|(i, (v, &t))| (v, t, given.get(i).cloned().unwrap_or(Flow::Known(None))))
            .collect();
        let result = self.apply(site.f, &args, invariant.is_some())?;
        let returned = self.once_past(constants, start, decls, result.is_some());
        if let (Some(shape), Some(result)) = (invariant, result) {
            if site.calls.result == Outcome::TryFolded {
                // An `Err` ends the fold.
                let ok = self.tester(site.returns, builtin::OK, &result)?;
                let next = self.payload(site.returns, builtin::OK, &result)?;
                self.assume(ok);
                self.accumulator_check(site, shape, Some(&next), "the next accumulator")?;
            } else {
                self.accumulator_check(site, shape, Some(&result), "the next accumulator")?;
            }
        }
        Ok(returned)
    }

    /// What is known since `start`, where a function was called with `args`
    /// and the encoder had `decls` declarations: `false` when the function
    /// never `returns`.
    fn once_past(&self, args: Vec<String>, start: Mark, decls: usize, returns: bool) -> Returned {
        let mut out = Returned {
            args,
            holds: Vec::new(),
            more: false,
        };
        if !returns {
            out.holds.push("false".to_owned());
            return out;
        }
        let since = self.pc.get(start.conditions..).unwrap_or_default();
        let mut known: Vec<String> = since
            .iter()
            .filter(|c| !c.sure)
            .map(|c| c.holds.clone())
            .collect();
        let facts = self.facts.get(start.facts..).unwrap_or_default();
        for fact in facts.iter().filter(|f| f.kept) {
            // What nothing proves is no fact of a proof (D-3050).
            if fact.promise.is_some() {
                out.more = true;
                continue;
            }
            let path = fact.path.get(start.conditions..).unwrap_or_default();
            known.push(implies(&and(path), &fact.holds));
        }
        // The constants of the body are what the facts define them as, each by
        // those before it.
        let made = self.decls.get(decls..).unwrap_or_default();
        let names: Vec<&str> = made.iter().filter_map(|d| fresh_name(d)).collect();
        let values: FxHashMap<&str, &str> = facts
            .iter()
            .filter(|f| f.path.is_empty())
            .filter_map(|f| f.holds.strip_prefix("(= ")?.strip_suffix(')'))
            .filter_map(|f| f.split_once("| "))
            .filter_map(|(name, value)| Some((name.strip_prefix('|')?, value)))
            .collect();
        for mut holds in known {
            let mut closed = true;
            for name in names.iter().rev() {
                if !holds.contains(name) {
                    continue;
                }
                match values.get(name.trim_matches('|')) {
                    Some(value) => holds = format!("(let (({name} {value})) {holds})"),
                    None => closed = false,
                }
            }
            if closed && holds != "true" {
                out.holds.push(holds);
            } else {
                out.more |= !closed;
            }
        }
        out
    }

    /// States what a run past the call of `site` with the result `r` knows of
    /// the elements that the function got (D-3098). What cannot be stated of
    /// each of them is an unknown condition of the path: no proof follows from
    /// it, and a counterexample is then none that a run surely reaches.
    fn past_calls(
        &mut self,
        site: &Site<'_, 'p>,
        returned: &Returned,
        r: &str,
    ) -> Result<(), Unsupported> {
        if returned.holds.is_empty() && !returned.more {
            return Ok(());
        }
        let (coll, coll_ty) = collection(site)?;
        let over = site.calls.over;
        // Which accumulator or which pair of elements a call got, nothing says.
        let elements = match site.calls.passes {
            Passes::Element => 0,
            Passes::Accumulator => 1,
            Passes::TwoElements | Passes::AtKey => returned.args.len(),
        };
        let (unsaid, args) = returned
            .args
            .split_at_checked(elements)
            .unwrap_or((&returned.args, &[]));
        let (other, said): (Vec<String>, Vec<String>) = returned
            .holds
            .iter()
            .cloned()
            .partition(|holds| args.is_empty() || unsaid.iter().any(|a| holds.contains(a)));
        let more = returned.more || !other.is_empty();
        let said = and(&said);
        let at = |element: &[String]| {
            let named = args.iter().zip(element);
            named
                .filter(|(arg, _)| said.contains(arg.as_str()))
                .fold(said.clone(), |term, (arg, x)| {
                    format!("(let (({arg} {x})) {term})")
                })
        };
        let every = self.every(over, &coll, coll_ty, |_, element| Some(at(element)))?;
        let every = every.filter(|_| said != "true");
        let ends = self.got_all(site, r)?;
        let all = ends.as_deref() == Some("true");
        if let (Some(every), Some(ends)) = (&every, &ends) {
            self.fact(&implies(ends, every));
        }
        if all && !more {
            return Ok(());
        }
        let total = self.size_of(over, &coll, coll_ty)?;
        let first = !all && over == Over::List && every.is_some();
        if first {
            let holds = at(&[nth(&coll, "0")]);
            self.fact(&implies(&format!("(< 0 {total})"), &holds));
        }
        let returns = self.constant("returns", Ty::BOOL)?;
        // Without elements there is no call, and a function of two gets none of
        // a single one.
        let one = site.calls.passes == Passes::TwoElements || (first && !more);
        let few = format!("(<= {total} {})", u8::from(one));
        let enough = match every {
            Some(every) if !more => or(&[few, every]),
            Some(_) | None => few,
        };
        self.fact(&implies(&enough, &returns));
        self.assume(returns);
        Ok(())
    }

    /// The term that says that the call of `site` with the result `r` passed
    /// every element on: `None` when no result says so.
    fn got_all(&mut self, site: &Site<'_, 'p>, r: &str) -> Result<Option<String>, Unsupported> {
        Ok(match site.calls.result {
            Outcome::Unknown
            | Outcome::Folded
            | Outcome::Scanned
            | Outcome::Mapped
            | Outcome::FilterMapped
            | Outcome::Filtered
            | Outcome::Partitioned
            | Outcome::Counted
            | Outcome::MappedValues => Some("true".to_owned()),
            Outcome::TriedEach | Outcome::TryFolded | Outcome::TryMapped => {
                Some(self.tester(site.ty, builtin::OK, r)?)
            }
            Outcome::Found | Outcome::FoundMapped | Outcome::Position => {
                Some(not(&self.tester(site.ty, builtin::SOME, r)?))
            }
            Outcome::Any => Some(not(r)),
            Outcome::All => Some(r.to_owned()),
            Outcome::TakenWhile => {
                let (coll, _) = collection(site)?;
                Some(eq(&len(r), &len(&coll)))
            }
            Outcome::DroppedWhile => Some(eq(&len(r), "0")),
            Outcome::SplitWhile => {
                let halves = self.tuple_fields(site.ty, r)?;
                halves.get(1).map(|rest| eq(&len(rest), "0"))
            }
            Outcome::Sorted | Outcome::Extreme | Outcome::Upserted => None,
        })
    }

    /// The obligation that `value` meets `shape`, the refined alias of the
    /// accumulator's parameter: the check of that parameter, when it is a
    /// closure's (D-2937).
    fn accumulator_check(
        &mut self,
        site: &Site<'_, 'p>,
        shape: &Refine,
        value: Option<&str>,
        which: &str,
    ) -> Result<(), Unsupported> {
        let (Some(value), Some(&ty)) = (value, site.params.first()) else {
            return Err(Unsupported("a fold without an accumulator".to_owned()));
        };
        let outer = std::mem::replace(&mut self.inlined, site.f.inlined.clone());
        let check = self.check.take();
        let mut span = site.f.span;
        if let Function::Closure { params, .. } = self.function(site.f)? {
            self.at(Check::Param {
                closure: site.f.at,
                index: 0,
            });
            if let Some(refined) = params.first().and_then(|p| p.refine.as_ref()) {
                span = refined.span;
            }
        }
        let goal = self.holds(shape, value, ty, &[]);
        let text = self.refine_text(shape);
        let first = self.pending.len();
        self.obligation(
            Kind::Assertion,
            goal.clone(),
            span,
            format!(
                "{which} of `{}` in `{}` may not meet its type: {text}",
                site.name,
                self.short()
            ),
            "the function's first parameter has this type".to_owned(),
        );
        // The function checks each accumulator that it gets. The last one is
        // the result, which no call checks (D-3004).
        for stated in self.pending.iter_mut().skip(first) {
            stated.unchecked = true;
        }
        self.check = check;
        self.inlined = outer;
        if let Ok(goal) = goal {
            self.assume(goal);
        }
        Ok(())
    }

    /// The condition that `element`, the arguments a function gets for one,
    /// is an element of the collection of `site`.
    fn member(&mut self, site: &Site<'_, 'p>, element: &[String]) -> Result<String, Unsupported> {
        let (coll, ty) = collection(site)?;
        let x = element.first().cloned().unwrap_or_default();
        match site.calls.over {
            Over::List => {
                let at = self.constant("at", Ty::INT)?;
                Ok(and(&[within(&at, &len(&coll)), eq(&x, &nth(&coll, &at))]))
            }
            Over::Set => {
                let set = self.contents(ty)?;
                Ok(set.stored(&coll, &x))
            }
            Over::Map => {
                let map = self.contents(ty)?;
                let value = element.get(1).cloned().unwrap_or_default();
                Ok(and(&[
                    map.stored(&coll, &x),
                    eq(&value, &map.at(&coll, &x)),
                ]))
            }
        }
    }

    /// The term that says what `body` says of every element of `coll`, a
    /// collection of `ty`: `None` when `body` has none for an element.
    fn every(
        &mut self,
        over: Over,
        coll: &str,
        ty: Ty,
        body: impl FnOnce(&mut Self, &[String]) -> Option<String>,
    ) -> Result<Option<String>, Unsupported> {
        self.fresh = self.fresh.saturating_add(1);
        match over {
            Over::List => {
                let i = sym(&format!("i!{}", self.fresh));
                let element = [nth(coll, &i)];
                Ok(body(self, &element).map(|body| {
                    let body = implies(&within(&i, &len(coll)), &body);
                    forall(&i, "Int", &body, &[])
                }))
            }
            Over::Set | Over::Map => {
                let x = sym(&format!("x!{}", self.fresh));
                let contents = self.contents(ty)?;
                let sort = self.sorts.sort(contents.key)?;
                let element = contents.element(coll, &x);
                let stored = contents.stored(coll, &x);
                Ok(body(self, &element).map(|body| {
                    forall(
                        &x,
                        &sort,
                        &implies(&stored, &body),
                        std::slice::from_ref(&stored),
                    )
                }))
            }
        }
    }

    /// The term that says that the function of `site` returns `True` for every
    /// element, or `False` for every element when `negated`.
    fn every_element(
        &mut self,
        site: &Site<'_, 'p>,
        negated: bool,
    ) -> Result<Option<String>, Unsupported> {
        let (coll, ty) = collection(site)?;
        self.every(site.calls.over, &coll, ty, |encoder, element| {
            let holds = encoder.at_element(site, element)?;
            Some(if negated { not(&holds) } else { holds })
        })
    }

    /// The result of the function of `site` for `element`, as a closed term.
    fn at_element(&mut self, site: &Site<'_, 'p>, element: &[String]) -> Option<String> {
        let args: Vec<(String, Ty)> = element
            .iter()
            .cloned()
            .zip(site.params.iter().copied())
            .collect();
        self.closed(site.f, &args)
    }

    /// What `value`, a result of the function of `site` for `element`, is known to
    /// be: the function's own term, its `ensures` clauses and its return type.
    fn known_result(&mut self, site: &Site<'_, 'p>, element: &[String], value: &str) -> String {
        let args: Vec<(String, Ty)> = element
            .iter()
            .cloned()
            .zip(site.params.iter().copied())
            .collect();
        let mut out = self.returned_facts(site.f, &args, value, site.returns);
        out.extend(self.closed(site.f, &args).map(|term| eq(value, &term)));
        and(&out)
    }

    /// A list `r` whose elements come from the elements of the list `xs`: a
    /// fresh function gives the place each comes from. `more` says what else is
    /// known of the element of `xs` and the one of `r`.
    fn comes_from(
        &mut self,
        r: &str,
        xs: &str,
        more: impl FnOnce(&mut Self, &str, &str) -> String,
    ) -> String {
        self.fresh = self.fresh.saturating_add(1);
        let from = sym(&format!("from!{}", self.fresh));
        let i = sym(&format!("i!{}", self.fresh));
        self.decls.push(format!("(declare-fun {from} (Int) Int)"));
        let at = format!("({from} {i})");
        let more = more(self, &nth(xs, &at), &nth(r, &i));
        let body = implies(&within(&i, &len(r)), &and(&[within(&at, &len(xs)), more]));
        forall(&i, "Int", &body, &[])
    }

    /// A result of the call of `site`, with what is known of it.
    fn outcome(
        &mut self,
        site: &Site<'_, 'p>,
        invariant: Option<&Refine>,
    ) -> Result<String, Unsupported> {
        let r = self.constant(site.name, site.ty)?;
        for fact in self.outcome_facts(site, invariant, &r)? {
            self.fact(&fact);
        }
        if self.withheld == Withheld::LeftOut {
            // Once more with what nothing proves, so that an obligation that
            // needs it says whose promise that is (D-3050).
            self.withheld = Withheld::LetIn;
            let more = self.outcome_facts(site, invariant, &r);
            self.withheld = Withheld::Nothing;
            for fact in more? {
                self.promise(&fact);
            }
        }
        Ok(r)
    }

    /// What is known of `r`, a result of the call of `site`.
    #[expect(clippy::too_many_lines, reason = "one arm per kind of result")]
    fn outcome_facts(
        &mut self,
        site: &Site<'_, 'p>,
        invariant: Option<&Refine>,
        r: &str,
    ) -> Result<Vec<String>, Unsupported> {
        let (coll, coll_ty) = collection(site)?;
        let over = site.calls.over;
        let mut facts: Vec<String> = Vec::new();
        match site.calls.result {
            Outcome::Unknown | Outcome::TriedEach => {}
            Outcome::Folded => {
                if let Some(shape) = invariant {
                    facts.extend(self.holds(shape, r, site.ty, &[]).ok());
                }
                if let Some((initial, _)) = site.args.get(1) {
                    let empty = eq(&self.size_of(over, &coll, coll_ty)?, "0");
                    facts.push(implies(&empty, &eq(r, initial)));
                }
            }
            Outcome::TryFolded => {
                let ok = self.tester(site.ty, builtin::OK, r)?;
                let last = self.payload(site.ty, builtin::OK, r)?;
                let ty = site.params.first().copied().unwrap_or(Ty::ERROR);
                if let Some(shape) = invariant
                    && let Ok(holds) = self.holds(shape, &last, ty, &[])
                {
                    facts.push(implies(&ok, &holds));
                }
                if let Some((initial, _)) = site.args.get(1) {
                    let empty = eq(&self.size_of(over, &coll, coll_ty)?, "0");
                    facts.push(implies(&empty, &and(&[ok, eq(&last, initial)])));
                }
            }
            Outcome::Scanned => {
                facts.push(eq(&len(r), &len(&coll)));
                let ty = site.params.first().copied().unwrap_or(Ty::ERROR);
                if let Some(shape) = invariant {
                    facts.extend(self.every(Over::List, r, site.ty, |encoder, element| {
                        encoder.holds(shape, element.first()?, ty, &[]).ok()
                    })?);
                }
            }
            Outcome::Mapped if over == Over::Set => {
                let from = self.contents(coll_ty)?;
                let to = self.contents(site.ty)?;
                facts.push(self.each_stored(&to, r, |encoder, y| {
                    let x = encoder.skolem(&to, from.key, y)?;
                    let known = encoder.known_result(site, std::slice::from_ref(&x), y);
                    Ok(and(&[from.stored(&coll, &x), known]))
                })?);
                facts.push(self.each_stored(&from, &coll, |encoder, x| {
                    let x = (x.to_owned(), from.key);
                    let y = encoder.closed(site.f, std::slice::from_ref(&x));
                    Ok(y.map_or_else(|| "true".to_owned(), |y| to.has(r, &y)))
                })?);
                facts.push(format!("(<= {} {})", to.size(r), from.size(&coll)));
            }
            Outcome::Mapped => {
                facts.push(eq(&len(r), &len(&coll)));
                facts.push(self.same_places(r, &coll, |encoder, x, y| {
                    encoder.known_result(site, &[x.to_owned()], y)
                }));
            }
            Outcome::TryMapped => {
                let ok = self.tester(site.ty, builtin::OK, r)?;
                let list = self.payload(site.ty, builtin::OK, r)?;
                facts.push(implies(&ok, &eq(&len(&list), &len(&coll))));
                let all = self.same_places(&list, &coll, |encoder, x, y| {
                    match encoder.ctor_value(site.returns, builtin::OK, &[y.to_owned()]) {
                        Ok(y) => encoder.known_result(site, &[x.to_owned()], &y),
                        Err(_) => "true".to_owned(),
                    }
                });
                facts.push(implies(&ok, &all));
                // An `Err` is what the function returned for some element.
                let failed = self.tester(site.ty, builtin::ERR, r)?;
                let error = self.payload(site.ty, builtin::ERR, r)?;
                let error = self.ctor_value(site.returns, builtin::ERR, &[error])?;
                let i = self.constant("i", Ty::INT)?;
                let of = self.known_result(site, &[nth(&coll, &i)], &error);
                facts.push(implies(&failed, &and(&[within(&i, &len(&coll)), of])));
            }
            Outcome::FilterMapped => {
                facts.push(format!("(<= {} {})", len(r), len(&coll)));
                facts.push(self.comes_from(r, &coll, |encoder, x, y| {
                    match encoder.ctor_value(site.returns, builtin::SOME, &[y.to_owned()]) {
                        Ok(y) => encoder.known_result(site, &[x.to_owned()], &y),
                        Err(_) => "true".to_owned(),
                    }
                }));
            }
            Outcome::Filtered if over != Over::List => {
                let from = self.contents(coll_ty)?;
                let kept = self.each_stored(&from, r, |encoder, x| {
                    let mut parts = vec![from.stored(&coll, x)];
                    if from.at.is_some() {
                        parts.push(eq(&from.at(r, x), &from.at(&coll, x)));
                    }
                    parts.extend(encoder.at_element(site, &from.element(&coll, x)));
                    Ok(and(&parts))
                })?;
                facts.push(kept);
                facts.extend(self.every(over, &coll, coll_ty, |encoder, element| {
                    let keep = encoder.at_element(site, element)?;
                    Some(implies(&keep, &from.stored(r, element.first()?)))
                })?);
                facts.push(format!("(<= {} {})", from.size(r), from.size(&coll)));
            }
            Outcome::Filtered => {
                facts.push(format!("(<= {} {})", len(r), len(&coll)));
                facts.push(self.comes_from(r, &coll, |encoder, x, y| {
                    let mut parts = vec![eq(y, x)];
                    parts.extend(encoder.at_element(site, &[y.to_owned()]));
                    and(&parts)
                }));
            }
            Outcome::Partitioned => {
                let halves = self.tuple_fields(site.ty, r)?;
                let mut lens = Vec::new();
                for (half, kept) in halves.iter().zip([true, false]) {
                    lens.push(len(half));
                    facts.push(self.comes_from(half, &coll, |encoder, x, y| {
                        let mut parts = vec![eq(y, x)];
                        parts.extend(
                            encoder
                                .at_element(site, &[y.to_owned()])
                                .map(|t| if kept { t } else { not(&t) }),
                        );
                        and(&parts)
                    }));
                }
                facts.push(eq(&len(&coll), &app("+", &lens)));
            }
            Outcome::Found => {
                let some = self.tester(site.ty, builtin::SOME, r)?;
                let found = self.payload(site.ty, builtin::SOME, r)?;
                let element = if over == Over::Map {
                    let pair = type_args(self.program, site.ty)
                        .first()
                        .copied()
                        .unwrap_or(Ty::ERROR);
                    self.tuple_fields(pair, &found)?
                } else {
                    vec![found]
                };
                let mut parts = vec![self.member(site, &element)?];
                parts.extend(self.at_element(site, &element));
                facts.push(implies(&some, &and(&parts)));
                if let Some(none) = self.every_element(site, true)? {
                    facts.push(or(&[some, none]));
                }
            }
            Outcome::FoundMapped => {
                let some = self.tester(site.ty, builtin::SOME, r)?;
                let at = self.constant("at", Ty::INT)?;
                let known = self.known_result(site, &[nth(&coll, &at)], r);
                facts.push(implies(&some, &and(&[within(&at, &len(&coll)), known])));
                let none = self.every(over, &coll, coll_ty, |encoder, element| {
                    let term = encoder.at_element(site, element)?;
                    let none = encoder.ctor_value(site.returns, builtin::NONE, &[]).ok()?;
                    Some(eq(&term, &none))
                })?;
                if let Some(none) = none {
                    facts.push(or(&[some, none]));
                }
            }
            Outcome::Position => {
                let some = self.tester(site.ty, builtin::SOME, r)?;
                let at = self.payload(site.ty, builtin::SOME, r)?;
                let mut parts = vec![within(&at, &len(&coll))];
                parts.extend(self.at_element(site, &[nth(&coll, &at)]));
                parts.extend(self.before(site, &coll, &at, true));
                facts.push(implies(&some, &and(&parts)));
                if let Some(none) = self.every_element(site, true)? {
                    facts.push(or(&[some, none]));
                }
            }
            Outcome::Any => {
                facts.extend(self.every_element(site, true)?.map(|t| eq(r, &not(&t))));
            }
            Outcome::All => {
                facts.extend(self.every_element(site, false)?.map(|t| eq(r, &t)));
            }
            Outcome::Counted => {
                let most = self.size_of(over, &coll, coll_ty)?;
                facts.push(format!("(and (<= 0 {r}) (<= {r} {most}))"));
            }
            Outcome::TakenWhile | Outcome::DroppedWhile | Outcome::SplitWhile => {
                let at = self.constant("at", Ty::INT)?;
                let all = len(&coll);
                facts.push(format!("(and (<= 0 {at}) (<= {at} {all}))"));
                let taken = format!("(seq.extract {coll} 0 {at})");
                let dropped = format!("(seq.extract {coll} {at} (- {all} {at}))");
                if site.calls.result == Outcome::TakenWhile {
                    facts.push(eq(r, &taken));
                } else if site.calls.result == Outcome::DroppedWhile {
                    facts.push(eq(r, &dropped));
                } else {
                    let halves = self.tuple_fields(site.ty, r)?;
                    facts.extend(both_are(&halves, &[taken, dropped]));
                }
                facts.extend(self.before(site, &coll, &at, false));
                if let Some(keeps) = self.at_element(site, &[nth(&coll, &at)]) {
                    facts.push(or(&[eq(&at, &all), not(&keeps)]));
                }
            }
            Outcome::Sorted => facts = self.sorted(r, &coll),
            Outcome::Extreme => facts = self.extreme(r, site.ty, &coll)?,
            Outcome::MappedValues => {
                let from = self.contents(coll_ty)?;
                let to = self.contents(site.ty)?;
                let known = self.each_stored(&to, r, |encoder, k| {
                    let element = from.element(&coll, k);
                    let known = encoder.known_result(site, &element, &to.at(r, k));
                    Ok(and(&[from.stored(&coll, k), known]))
                })?;
                facts.push(known);
                let sort = self.sorts.sort(from.key)?;
                self.fresh = self.fresh.saturating_add(1);
                let k = sym(&format!("k!{}", self.fresh));
                let (new, old) = (to.has(r, &k), from.has(&coll, &k));
                facts.push(forall(
                    &k,
                    &sort,
                    &eq(&new, &old),
                    &[new.clone(), old.clone()],
                ));
                facts.push(eq(&to.size(r), &from.size(&coll)));
            }
            Outcome::Upserted => {
                return Err(Unsupported("an update without its key".to_owned()));
            }
        }
        Ok(facts)
    }

    /// That the function of `site` returned `True` for each element before `at`,
    /// or `False` when `negated`.
    fn before(&mut self, site: &Site<'_, 'p>, xs: &str, at: &str, negated: bool) -> Option<String> {
        self.fresh = self.fresh.saturating_add(1);
        let i = sym(&format!("i!{}", self.fresh));
        let holds = self.at_element(site, &[nth(xs, &i)])?;
        let holds = if negated { not(&holds) } else { holds };
        Some(forall(&i, "Int", &implies(&within(&i, at), &holds), &[]))
    }

    /// That `body` holds of the elements at each place of the lists `r` and
    /// `xs`, which are as long.
    fn same_places(
        &mut self,
        r: &str,
        xs: &str,
        body: impl FnOnce(&mut Self, &str, &str) -> String,
    ) -> String {
        self.fresh = self.fresh.saturating_add(1);
        let i = sym(&format!("i!{}", self.fresh));
        let body = body(self, &nth(xs, &i), &nth(r, &i));
        if body == "true" {
            return body;
        }
        forall(&i, "Int", &implies(&within(&i, &len(xs)), &body), &[])
    }

    /// `map::upsert`: a call of its function for what the map holds at the key,
    /// and the map with the result there.
    fn upsert(&mut self, site: &Site<'_, 'p>) -> Result<Option<String>, Unsupported> {
        let (m, map_ty) = collection(site)?;
        let key = site.args.get(1).map_or("", |(v, _)| v.as_str());
        let map = self.contents(map_ty)?;
        let option = site.params.first().copied().unwrap_or(Ty::ERROR);
        let some = self.ctor_value(option, builtin::SOME, &[map.at(&m, key)])?;
        let none = self.ctor_value(option, builtin::NONE, &[])?;
        let found = self.bind("found", option, ite(&map.has(&m, key), &some, &none))?;
        if let Some(pred) = self.valid_pred(option) {
            self.meets_type(&app(&pred, std::slice::from_ref(&found)), option);
        }
        self.held(&map, &m, key)?;
        let given = site.f.given.as_ref().and_then(|g| g.first()).cloned();
        let args = [(found, option, given.unwrap_or(Flow::Known(None)))];
        let Some(value) = self.apply(site.f, &args, false)? else {
            return Ok(None);
        };
        let r = self.constant(site.name, site.ty)?;
        for fact in self.inserted(&map, &r, &m, key, &value)? {
            self.fact(&fact);
        }
        Ok(Some(r))
    }

    // Maps and sets.

    /// The unknown functions of the contents of `ty`, a map or a set, declared
    /// on first use.
    fn contents(&mut self, ty: Ty) -> Result<Contents, Unsupported> {
        let args = type_args(self.program, ty);
        let is_map = matches!(
            self.program.kind(ty),
            TyKind::Named { def, .. } if *def == builtin::MAP
        );
        let key = args
            .first()
            .copied()
            .ok_or_else(|| Unsupported("a collection without its elements' type".to_owned()))?;
        let shown = self.sorts.display(ty);
        let name = |what: &str| sym(&format!("{what} {shown}"));
        let exact = !self.holds_float(key, &mut Vec::new());
        let out = Contents {
            sort: self.sorts.sort(ty)?,
            key,
            has: name("has"),
            at: is_map.then(|| name("at")),
            stored: name(if exact { "has" } else { "stored" }),
            size: name("size"),
            exact,
        };
        if self.logic.insert(out.has.clone(), Logic::Done).is_some() {
            return Ok(out);
        }
        let sort = &out.sort;
        let key_sort = self.sorts.sort(key)?;
        self.decls.push(format!(
            "(declare-fun {} ({sort} {key_sort}) Bool)",
            out.has
        ));
        self.decls
            .push(format!("(declare-fun {} ({sort}) Int)", out.size));
        if let Some(at) = &out.at {
            let value = self.sorts.sort(args.get(1).copied().unwrap_or(Ty::ERROR))?;
            self.decls
                .push(format!("(declare-fun {at} ({sort} {key_sort}) {value})"));
        }
        let (m, k) = (sym("m"), sym("k"));
        let size = out.size(&m);
        self.facts.push(Fact::always(forall(
            &m,
            sort,
            &format!("(<= 0 {size})"),
            std::slice::from_ref(&size),
        )));
        // What holds something has a size.
        let (has, stored) = (out.has(&m, &k), out.stored(&m, &k));
        let both = |body: &str, pattern: &str| {
            format!("(forall (({m} {sort}) ({k} {key_sort})) (! {body} :pattern ({pattern})))")
        };
        let sized = both(&implies(&has, &format!("(< 0 {size})")), &has);
        self.facts.push(Fact::always(sized));
        if !exact {
            self.decls.push(format!(
                "(declare-fun {} ({sort} {key_sort}) Bool)",
                out.stored
            ));
            // `==` is reflexive, so the value has what it stores.
            self.facts
                .push(Fact::always(both(&implies(&stored, &has), &stored)));
        }
        Ok(out)
    }

    /// Adds, where equal keys can differ, that what `m` holds at `key` is what
    /// it holds at some key that it stores.
    fn held(&mut self, map: &Contents, m: &str, key: &str) -> Result<(), Unsupported> {
        if map.exact || map.at.is_none() || self.def_depth > 0 {
            return Ok(());
        }
        let stored = self.constant("stored", map.key)?;
        let known = and(&[
            map.stored(m, &stored),
            eq(&map.at(m, key), &map.at(m, &stored)),
        ]);
        self.fact(&implies(&map.has(m, key), &known));
        Ok(())
    }

    /// A fresh function of the keys of `of`, applied to `key`: a value of `ty`.
    fn skolem(&mut self, of: &Contents, ty: Ty, key: &str) -> Result<String, Unsupported> {
        self.fresh = self.fresh.saturating_add(1);
        let name = sym(&format!("of!{}", self.fresh));
        let (from, to) = (self.sorts.sort(of.key)?, self.sorts.sort(ty)?);
        self.decls
            .push(format!("(declare-fun {name} ({from}) {to})"));
        Ok(format!("({name} {key})"))
    }

    /// That `body` holds of each key that `r` stores.
    fn each_stored(
        &mut self,
        of: &Contents,
        r: &str,
        body: impl FnOnce(&mut Self, &str) -> Result<String, Unsupported>,
    ) -> Result<String, Unsupported> {
        self.fresh = self.fresh.saturating_add(1);
        let k = sym(&format!("k!{}", self.fresh));
        let sort = self.sorts.sort(of.key)?;
        let stored = of.stored(r, &k);
        let body = body(self, &k)?;
        Ok(forall(
            &k,
            &sort,
            &implies(&stored, &body),
            std::slice::from_ref(&stored),
        ))
    }

    /// That `r` has exactly the keys for which `what` holds, where `==` is the
    /// solver's equality. `others` are the values it is made of.
    fn has_exactly(
        &mut self,
        of: &Contents,
        r: &str,
        others: &[&str],
        what: impl FnOnce(&str) -> String,
    ) -> Result<String, Unsupported> {
        self.fresh = self.fresh.saturating_add(1);
        let k = sym(&format!("k!{}", self.fresh));
        let sort = self.sorts.sort(of.key)?;
        let has = of.has(r, &k);
        let mut patterns = vec![has.clone()];
        patterns.extend(others.iter().map(|m| of.has(m, &k)));
        Ok(forall(&k, &sort, &eq(&has, &what(&k)), &patterns))
    }

    /// What `r` holds: `m` with `value` at `key`, or the set `m` with `key`.
    fn inserted(
        &mut self,
        of: &Contents,
        r: &str,
        m: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<String>, Unsupported> {
        let mut out = vec![of.has(r, key)];
        if of.at.is_some() {
            out.push(eq(&of.at(r, key), value));
        }
        out.push(eq(
            &of.size(r),
            &format!("(+ {} {})", of.size(m), ite(&of.has(m, key), "0", "1")),
        ));
        if of.exact {
            out.push(self.has_exactly(of, r, &[m], |k| or(&[of.has(m, k), eq(k, key)]))?);
        }
        out.push(self.each_stored(of, r, |_, k| {
            let same = and(&[of.stored(m, k), eq(&of.at(r, k), &of.at(m, k))]);
            Ok(if of.exact {
                or(&[eq(k, key), same])
            } else {
                // The key that stays may be the one that was there.
                let here = or(&[of.stored(m, k), eq(k, key)]);
                let new = if of.at.is_some() {
                    and(&[here, eq(&of.at(r, k), value)])
                } else {
                    here
                };
                or(&[same, new])
            })
        })?);
        Ok(out)
    }

    /// What `r` holds: `m` without `key`.
    fn removed(
        &mut self,
        of: &Contents,
        r: &str,
        m: &str,
        key: &str,
    ) -> Result<Vec<String>, Unsupported> {
        let mut out = vec![
            not(&of.has(r, key)),
            eq(
                &of.size(r),
                &format!("(- {} {})", of.size(m), ite(&of.has(m, key), "1", "0")),
            ),
        ];
        if of.exact {
            out.push(self.has_exactly(of, r, &[m], |k| and(&[of.has(m, k), not(&eq(k, key))]))?);
        }
        out.push(self.each_stored(of, r, |_, k| {
            Ok(and(&[of.stored(m, k), eq(&of.at(r, k), &of.at(m, k))]))
        })?);
        Ok(out)
    }

    // Parts of values.

    /// The number of elements of `coll`.
    fn size_of(&mut self, over: Over, coll: &str, ty: Ty) -> Result<String, Unsupported> {
        Ok(match over {
            Over::List => len(coll),
            Over::Set | Over::Map => self.contents(ty)?.size(coll),
        })
    }

    /// The first field of `value`, built by `ctor`.
    fn payload(&mut self, ty: Ty, ctor: DefId, value: &str) -> Result<String, Unsupported> {
        let sort = self.sorts.ctor(ty, ctor)?;
        let field = sort
            .fields
            .first()
            .ok_or_else(|| Unsupported("a constructor without a field".to_owned()))?;
        Ok(app(&field.selector, &[value.to_owned()]))
    }

    /// The fields of `value`, a tuple of `ty`.
    fn tuple_fields(&mut self, ty: Ty, value: &str) -> Result<Vec<String>, Unsupported> {
        let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
            return Err(Unsupported("a tuple of another type".to_owned()));
        };
        let fields = ctors.into_iter().next().map_or_else(Vec::new, |c| c.fields);
        Ok(fields
            .iter()
            .map(|f| app(&f.selector, &[value.to_owned()]))
            .collect())
    }

    /// The tuple of `ty` with `fields`.
    fn tuple_value(&mut self, ty: Ty, fields: &[String]) -> Result<String, Unsupported> {
        let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
            return Err(Unsupported("a tuple of another type".to_owned()));
        };
        let ctor = ctors.first().map_or_else(String::new, |c| c.smt.clone());
        Ok(app(&ctor, fields))
    }

    /// `Some(value)` where `when` holds, `None` elsewhere.
    fn some_when(&mut self, ty: Ty, when: &str, value: &str) -> Result<String, Unsupported> {
        let some = self.ctor_value(ty, builtin::SOME, &[value.to_owned()])?;
        let none = self.ctor_value(ty, builtin::NONE, &[])?;
        Ok(ite(when, &some, &none))
    }

    // First-order functions.

    fn arith(arith: Arith, args: &[&str]) -> String {
        let (a, b) = (
            args.first().copied().unwrap_or("0"),
            args.get(1).copied().unwrap_or("0"),
        );
        match arith {
            Arith::Add => format!("(+ {a} {b})"),
            Arith::Sub => format!("(- {a} {b})"),
            Arith::Mul => format!("(* {a} {b})"),
            Arith::Neg => format!("(- {a})"),
            Arith::Same => a.to_owned(),
        }
    }

    /// The obligation of the strict level that `cond` holds, since the
    /// kernel panics with an overflow where it does not.
    fn no_overflow(&mut self, cond: &str, ty: Ty, span: Span) {
        let shown = self.sorts.display(ty);
        self.obligation(
            Kind::Overflow,
            Ok(cond.to_owned()),
            span,
            format!("arithmetic in `{}` may overflow `{shown}`", self.short()),
            "this may overflow".to_owned(),
        );
        self.assume(cond.to_owned());
    }

    /// A checked operation: `Ok` of the number when it is in the range of the
    /// result's type. An `Int` is 64 bits wide here on both targets: on JS the
    /// kernels return `Err` only outside them, and panic for a number that no
    /// `Int` of JS holds (D-2938).
    fn checked(
        &mut self,
        arith: Arith,
        args: &[&str],
        ret: Ty,
        span: Span,
    ) -> Result<String, Unsupported> {
        let value = Self::arith(arith, args);
        let is_result = matches!(
            self.program.kind(ret),
            TyKind::Named { def, .. } if *def == builtin::RESULT
        );
        if !is_result {
            // A conversion to a type that holds every number of the other.
            return Ok(value);
        }
        let value = if self.def_depth == 0 {
            self.bind("number", Ty::INT, value)?
        } else {
            value
        };
        let number = type_args(self.program, ret)
            .first()
            .copied()
            .unwrap_or(Ty::ERROR);
        let fits = self.fits_width(&value, number)?;
        if number == Ty::INT
            && self.level == Level::Strict(Target::Js)
            && let Some((lo, hi)) = self.range(Ty::INT)
        {
            let safe = between(&value, lo, hi);
            self.no_overflow(&or(&[safe, not(&fits)]), Ty::INT, span);
        }
        let ok = self.ctor_value(ret, builtin::OK, &[value])?;
        let nil = self.nil()?;
        let err = self.ctor_value(ret, builtin::ERR, &[nil])?;
        Ok(ite(&fits, &ok, &err))
    }

    /// That `value` is in the range of the bits of `ty`, 64 for an `Int`.
    fn fits_width(&mut self, value: &str, ty: Ty) -> Result<String, Unsupported> {
        let SortKind::Int { width, signed, .. } = self.sorts.kind(ty)? else {
            return Err(Unsupported("arithmetic of no integer".to_owned()));
        };
        let (lo, hi) = bits_range(width, signed);
        Ok(between(value, lo, hi))
    }

    /// A wrapping operation: the number modulo two to the width of the type.
    /// An `Int` wraps at 64 bits on both targets, and on JS the kernel panics
    /// when the result is no `Int` of JS (D-2938).
    fn wrapping(
        &mut self,
        arith: Arith,
        args: &[&str],
        ret: Ty,
        span: Span,
    ) -> Result<String, Unsupported> {
        let value = Self::arith(arith, args);
        let SortKind::Int { width, signed, .. } = self.sorts.kind(ret)? else {
            return Err(Unsupported("arithmetic of no integer".to_owned()));
        };
        let (lo, hi) = bits_range(width, signed);
        let full = smt::int(hi.saturating_sub(lo).saturating_add(1));
        let wrapped = if signed {
            let half = smt::int(lo.saturating_neg());
            format!("(- (mod (+ {value} {half}) {full}) {half})")
        } else {
            format!("(mod {value} {full})")
        };
        if ret == Ty::INT
            && self.level == Level::Strict(Target::Js)
            && let Some((lo, hi)) = self.range(Ty::INT)
        {
            self.no_overflow(&between(&wrapped, lo, hi), Ty::INT, span);
        }
        Ok(wrapped)
    }

    /// A function whose result is a term of its arguments.
    fn term(
        &mut self,
        term: Term,
        args: &[&str],
        first: Ty,
        ret: Ty,
    ) -> Result<String, Unsupported> {
        let arg = |i: usize| args.get(i).copied().unwrap_or_default();
        let (a, b, c) = (arg(0), arg(1), arg(2));
        Ok(match term {
            Term::Length => len(a),
            Term::Get => {
                let when = within(b, &len(a));
                self.some_when(ret, &when, &nth(a, b))?
            }
            Term::Push => format!("(seq.++ {a} {})", unit(b)),
            Term::Prepend => format!("(seq.++ {} {a})", unit(b)),
            Term::Append => format!("(seq.++ {a} {b})"),
            Term::Set => {
                let set = format!(
                    "(seq.++ (seq.extract {a} 0 {b}) {} (seq.extract {a} (+ {b} 1) {}))",
                    unit(c),
                    len(a)
                );
                ite(&within(b, &len(a)), &set, a)
            }
            Term::Slice => {
                let start = at_least_zero(b);
                format!("(seq.extract {a} {start} (- {c} {start}))")
            }
            Term::Take => format!("(seq.extract {a} 0 {b})"),
            Term::Drop => format!("(seq.extract {a} {} {})", at_least_zero(b), len(a)),
            Term::SplitAt => {
                let take = format!("(seq.extract {a} 0 {b})");
                let drop = format!("(seq.extract {a} {} {})", at_least_zero(b), len(a));
                self.tuple_value(ret, &[take, drop])?
            }
            Term::NoBytes => format!("(as seq.empty {})", self.sorts.sort(ret)?),
            Term::SameItems => a.to_owned(),
            Term::TextLength => format!("(str.len {a})"),
            Term::StartsWith => format!("(str.prefixof {b} {a})"),
            Term::EndsWith => format!("(str.suffixof {b} {a})"),
            Term::TextContains => format!("(str.contains {a} {b})"),
            Term::TextAdd => format!("(str.++ {a} {b})"),
            Term::TextCompare => self.ordered(ret, &eq(a, b), &format!("(str.< {a} {b})"))?,
            Term::BigCompare => {
                let number = self.big_number(first)?;
                let left = app(&number, &[a.to_owned()]);
                let right = app(&number, &[b.to_owned()]);
                self.ordered(ret, &eq(&left, &right), &format!("(< {left} {right})"))?
            }
            Term::MapSize | Term::SetSize => self.contents(first)?.size(a),
            Term::MapIsEmpty | Term::SetIsEmpty => eq(&self.contents(first)?.size(a), "0"),
            Term::MapHasKey | Term::SetContains => self.contents(first)?.has(a, b),
            Term::MapGet => {
                let map = self.contents(first)?;
                self.held(&map, a, b)?;
                self.some_when(ret, &map.has(a, b), &map.at(a, b))?
            }
        })
    }

    /// The `Order` of two values, of the type `ret`: `Equal` where `equal`
    /// holds, and else `Less` where `less` does.
    fn ordered(&mut self, ret: Ty, equal: &str, less: &str) -> Result<String, Unsupported> {
        let when_less = self.ctor_value(ret, builtin::LESS, &[])?;
        let when_equal = self.ctor_value(ret, builtin::EQUAL, &[])?;
        let greater = self.ctor_value(ret, builtin::GREATER, &[])?;
        Ok(ite(equal, &when_equal, &ite(less, &when_less, &greater)))
    }

    /// The function from a `BigInt`, the type `ty`, to its number: that of a
    /// `Small` is the one it holds, and that of a `Big` is unknown (D-3047).
    fn big_number(&mut self, ty: Ty) -> Result<String, Unsupported> {
        let name = sym("std::bigint::BigInt.number");
        if self.logic.contains_key(&name) {
            return Ok(name);
        }
        let sort = self.sorts.sort(ty)?;
        let SortKind::Adt(ctors) = self.sorts.kind(ty)? else {
            return Err(Unsupported("a `BigInt` that is no datatype".to_owned()));
        };
        let held = ctors.iter().find_map(|c| match c.fields.as_slice() {
            [field] if field.ty == Ty::INT => Some((c.def?, field.selector.clone())),
            _ => None,
        });
        let (small, number) =
            held.ok_or_else(|| Unsupported("a `BigInt` without its small form".to_owned()))?;
        let is_small = self.tester(ty, small, "n")?;
        let big = sym("std::bigint::BigInt.big");
        self.decls.push(format!("(declare-fun {big} ({sort}) Int)"));
        let of = ite(&is_small, &format!("({number} n)"), &format!("({big} n)"));
        self.decls
            .push(format!("(define-fun {name} ((n {sort})) Int {of})"));
        self.logic.insert(name.clone(), Logic::Done);
        Ok(name)
    }

    /// The facts of `r`, the result of a function that the prover knows some
    /// facts of.
    #[expect(clippy::too_many_lines, reason = "one arm per function")]
    pub(super) fn model_facts(
        &mut self,
        facts: Facts,
        args: &[(String, Ty)],
        r: &str,
        ret: Ty,
    ) -> Result<(), Unsupported> {
        let arg = |i: usize| args.get(i).map_or("", |(v, _)| v.as_str());
        let ty = |i: usize| args.get(i).map_or(Ty::ERROR, |(_, t)| *t);
        let (a, b, c) = (arg(0), arg(1), arg(2));
        self.fresh = self.fresh.saturating_add(1);
        let at = sym(&format!("i!{}", self.fresh));
        let each = |body: &str| forall(&at, "Int", &implies(&within(&at, &len(r)), body), &[]);
        let found: Vec<String> = match facts {
            Facts::Range => vec![
                eq(&len(r), &at_least_zero(&format!("(- {b} {a})"))),
                each(&eq(&nth(r, &at), &format!("(+ {a} {at})"))),
            ],
            Facts::Repeat => vec![eq(&len(r), &at_least_zero(b)), each(&eq(&nth(r, &at), a))],
            Facts::Reverse => vec![
                eq(&len(r), &len(a)),
                each(&eq(
                    &nth(r, &at),
                    &nth(a, &format!("(- {} 1 {at})", len(a))),
                )),
            ],
            Facts::Enumerate => {
                let pair = self.elem(ret)?;
                let fields = self.tuple_fields(pair, &nth(r, &at))?;
                vec![
                    eq(&len(r), &len(a)),
                    each(&and(&both_are(&fields, &[at.clone(), nth(a, &at)]))),
                ]
            }
            Facts::Zip => {
                let pair = self.elem(ret)?;
                let fields = self.tuple_fields(pair, &nth(r, &at))?;
                let (left, right) = (len(a), len(b));
                vec![
                    eq(&len(r), &format!("(ite (< {left} {right}) {left} {right})")),
                    each(&and(&both_are(&fields, &[nth(a, &at), nth(b, &at)]))),
                ]
            }
            Facts::Unique => vec![
                format!("(<= {} {})", len(r), len(a)),
                eq(&eq(&len(r), "0"), &eq(&len(a), "0")),
                self.comes_from(r, a, |_, x, y| eq(y, x)),
            ],
            Facts::Sorted => self.sorted(r, a),
            Facts::Extreme => self.extreme(r, ret, a)?,
            Facts::MapNew | Facts::SetNew => {
                let of = self.contents(ret)?;
                vec![
                    eq(&of.size(r), "0"),
                    self.has_exactly(&of, r, &[], |_| "false".to_owned())?,
                ]
            }
            Facts::MapFromList | Facts::SetFromList => {
                let of = self.contents(ret)?;
                self.made_of(&of, r, a, ty(0))?
            }
            Facts::MapInsert | Facts::SetInsert => {
                let of = self.contents(ret)?;
                self.inserted(&of, r, a, b, c)?
            }
            Facts::MapRemove | Facts::SetRemove => {
                let of = self.contents(ret)?;
                self.removed(&of, r, a, b)?
            }
            Facts::MapPop => {
                let of = self.contents(ty(0))?;
                let parts = self.tuple_fields(ret, r)?;
                let [popped, others] = parts.as_slice() else {
                    return Err(Unsupported("a pair of another type".to_owned()));
                };
                let TyKind::Tuple(elems) = self.program.kind(ret) else {
                    return Err(Unsupported("a pair of another type".to_owned()));
                };
                let option = elems.first().copied().unwrap_or(Ty::ERROR);
                self.held(&of, a, b)?;
                let was = self.some_when(option, &of.has(a, b), &of.at(a, b))?;
                let mut out = self.removed(&of, others, a, b)?;
                out.push(eq(popped, &was));
                out
            }
            Facts::MapMerge | Facts::SetUnion => {
                let of = self.contents(ret)?;
                self.united(&of, r, a, b)?
            }
            Facts::MapKeys | Facts::SetToList => {
                let of = self.contents(ty(0))?;
                vec![eq(&len(r), &of.size(a)), each(&of.stored(a, &nth(r, &at)))]
            }
            Facts::MapValues => {
                let of = self.contents(ty(0))?;
                let from = sym(&format!("from!{}", self.fresh));
                let key = self.sorts.sort(of.key)?;
                self.decls.push(format!("(declare-fun {from} (Int) {key})"));
                let key = format!("({from} {at})");
                vec![
                    eq(&len(r), &of.size(a)),
                    each(&and(&[
                        of.stored(a, &key),
                        eq(&nth(r, &at), &of.at(a, &key)),
                    ])),
                ]
            }
            Facts::MapToList => {
                let of = self.contents(ty(0))?;
                let pair = self.elem(ret)?;
                let fields = self.tuple_fields(pair, &nth(r, &at))?;
                let key = fields.first().cloned().unwrap_or_default();
                let value = fields.get(1).cloned().unwrap_or_default();
                vec![
                    eq(&len(r), &of.size(a)),
                    each(&and(&[of.stored(a, &key), eq(&value, &of.at(a, &key))])),
                ]
            }
            Facts::SetIntersection => {
                let of = self.contents(ret)?;
                let mut out = vec![
                    format!("(<= {} {})", of.size(r), of.size(a)),
                    format!("(<= {} {})", of.size(r), of.size(b)),
                    // The elements are those that the first set stores.
                    self.each_stored(&of, r, |_, x| Ok(and(&[of.stored(a, x), of.has(b, x)])))?,
                ];
                if of.exact {
                    out.push(
                        self.has_exactly(&of, r, &[a, b], |x| and(&[of.has(a, x), of.has(b, x)]))?,
                    );
                }
                out
            }
            Facts::SetDifference => {
                let of = self.contents(ret)?;
                let mut out = vec![
                    format!("(<= {} {})", of.size(r), of.size(a)),
                    self.each_stored(&of, r, |_, x| {
                        Ok(and(&[of.stored(a, x), not(&of.has(b, x))]))
                    })?,
                ];
                if of.exact {
                    out.push(self.has_exactly(&of, r, &[a, b], |x| {
                        and(&[of.has(a, x), not(&of.has(b, x))])
                    })?);
                }
                out
            }
        };
        for fact in found {
            self.truth(&fact);
        }
        Ok(())
    }

    /// The type of the elements of `ty`, a list or a `Bytes`.
    fn elem(&mut self, ty: Ty) -> Result<Ty, Unsupported> {
        match self.sorts.kind(ty)? {
            SortKind::Seq(elem) => Ok(elem),
            SortKind::Int { .. }
            | SortKind::Bool
            | SortKind::Str
            | SortKind::Float { .. }
            | SortKind::Adt(_)
            | SortKind::Opaque => Err(Unsupported("a list of another type".to_owned())),
        }
    }

    /// `r` is `xs` in another order.
    fn sorted(&mut self, r: &str, xs: &str) -> Vec<String> {
        vec![
            eq(&len(r), &len(xs)),
            self.comes_from(r, xs, |_, x, y| eq(y, x)),
        ]
    }

    /// `r` is `Some` element of `xs`, or `None` when it is empty.
    fn extreme(&mut self, r: &str, ty: Ty, xs: &str) -> Result<Vec<String>, Unsupported> {
        let at = self.constant("at", Ty::INT)?;
        let some = self.some_when(ty, &format!("(< 0 {})", len(xs)), &nth(xs, &at))?;
        Ok(vec![
            implies(&format!("(< 0 {})", len(xs)), &within(&at, &len(xs))),
            eq(r, &some),
        ])
    }

    /// What `r` holds, the map or the set of the list `xs`.
    fn made_of(
        &mut self,
        of: &Contents,
        r: &str,
        xs: &str,
        list: Ty,
    ) -> Result<Vec<String>, Unsupported> {
        self.fresh = self.fresh.saturating_add(1);
        let i = sym(&format!("i!{}", self.fresh));
        let item = self.elem(list)?;
        let part =
            |encoder: &mut Self, at: &str| -> Result<(String, Option<String>), Unsupported> {
                let x = nth(xs, at);
                if of.at.is_none() {
                    return Ok((x, None));
                }
                let fields = encoder.tuple_fields(item, &x)?;
                Ok((
                    fields.first().cloned().unwrap_or_default(),
                    fields.get(1).cloned(),
                ))
            };
        let mut out = vec![
            format!("(<= {} {})", of.size(r), len(xs)),
            eq(&eq(&of.size(r), "0"), &eq(&len(xs), "0")),
        ];
        if of.exact && of.at.is_none() {
            // The solver answers this for a written list at once, where the
            // quantifier below keeps it searching.
            out.push(self.has_exactly(of, r, &[], |k| {
                app("seq.contains", &[xs.to_owned(), unit(k)])
            })?);
        } else {
            let (key, _) = part(self, &i)?;
            let every = implies(&within(&i, &len(xs)), &of.has(r, &key));
            out.push(forall(&i, "Int", &every, &[]));
        }
        out.push(self.each_stored(of, r, |encoder, k| {
            // The pair the key came from, and the one the value came from:
            // the last with an equal key, which is the same pair or a later
            // one with the same key where `==` is the solver's equality.
            let at = encoder.skolem(of, Ty::INT, k)?;
            let (key, value) = part(encoder, &at)?;
            let mut parts = vec![within(&at, &len(xs)), eq(k, &key)];
            if let Some(value) = value {
                if of.exact {
                    parts.push(eq(&of.at(r, k), &value));
                } else {
                    let at = encoder.skolem(of, Ty::INT, k)?;
                    let (_, value) = part(encoder, &at)?;
                    parts.push(within(&at, &len(xs)));
                    parts.extend(value.map(|v| eq(&of.at(r, k), &v)));
                }
            }
            Ok(and(&parts))
        })?);
        Ok(out)
    }

    /// What `r` holds: `a` with everything of `b`, whose values win.
    fn united(
        &mut self,
        of: &Contents,
        r: &str,
        a: &str,
        b: &str,
    ) -> Result<Vec<String>, Unsupported> {
        let mut out = vec![
            format!("(<= {} {})", of.size(a), of.size(r)),
            format!("(<= {} {})", of.size(b), of.size(r)),
            format!("(<= {} (+ {} {}))", of.size(r), of.size(a), of.size(b)),
        ];
        if of.exact {
            out.push(self.has_exactly(of, r, &[a, b], |k| or(&[of.has(a, k), of.has(b, k)]))?);
        }
        let is_map = of.at.is_some();
        out.push(self.each_stored(of, r, |encoder, k| {
            if !is_map {
                return Ok(or(&[of.stored(a, k), of.stored(b, k)]));
            }
            if of.exact {
                let value = ite(&of.has(b, k), &of.at(b, k), &of.at(a, k));
                return Ok(eq(&of.at(r, k), &value));
            }
            let other = encoder.skolem(of, of.key, k)?;
            Ok(and(&[
                or(&[of.stored(a, k), of.stored(b, k)]),
                or(&[
                    and(&[of.stored(a, k), eq(&of.at(r, k), &of.at(a, k))]),
                    and(&[of.stored(b, &other), eq(&of.at(r, k), &of.at(b, &other))]),
                ]),
            ]))
        })?);
        Ok(out)
    }

    /// The term that says that every key and value of `m`, a map of `ty`, or
    /// every element of a set, meets `key` and `value`, what a type writes of
    /// them (D-2936).
    pub(super) fn contents_hold(
        &mut self,
        ty: Ty,
        m: &str,
        key: impl FnOnce(&mut Self, &str, Ty) -> Result<String, Unsupported>,
        value: impl FnOnce(&mut Self, &str, Ty) -> Result<String, Unsupported>,
    ) -> Result<String, Unsupported> {
        let of = self.contents(ty)?;
        let args = type_args(self.program, ty);
        self.each_stored(&of, m, |encoder, k| {
            let mut parts = vec![key(encoder, k, of.key)?];
            if of.at.is_some() {
                let ty = args.get(1).copied().unwrap_or(Ty::ERROR);
                parts.push(value(encoder, &of.at(m, k), ty)?);
            }
            parts.retain(|p| p != "true");
            Ok(and(&parts))
        })
    }
}

/// Whether `contract` has `requires` clauses of its own, besides the refined
/// aliases of its parameters.
pub(super) fn has_requires(contract: Option<&Contract>) -> bool {
    contract.is_some_and(|c| !c.requires.is_empty())
}

/// The collection of a call and its type.
fn collection(site: &Site<'_, '_>) -> Result<(String, Ty), Unsupported> {
    site.args
        .first()
        .cloned()
        .ok_or_else(|| Unsupported("a call without its collection".to_owned()))
}

/// The refined alias that the closure's body `body` says of its value.
fn written_result(frame: &Frame<'_>, body: ExprId) -> Option<Refine> {
    let kind = &frame.body.expr(body)?.kind;
    if let ExprKind::Refined { check, .. } = kind {
        return check.shape.check_part();
    }
    if let ExprKind::Block { tail, .. } = kind {
        return written_result(frame, (*tail)?);
    }
    None
}

/// The name that `decl` declares, when it is one of a fresh constant or of a
/// fresh function: both have a number after `!`.
fn fresh_name(decl: &str) -> Option<&str> {
    let rest = decl
        .strip_prefix("(declare-const ")
        .or_else(|| decl.strip_prefix("(declare-fun "))?;
    let end = rest.get(1..)?.find('|')?.checked_add(2)?;
    let name = rest.get(..end)?;
    let number = name.strip_suffix('|')?.rsplit_once('!')?.1;
    let fresh = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    fresh.then_some(name)
}

/// The equations of `fields` with `values`.
fn both_are(fields: &[String], values: &[String]) -> Vec<String> {
    fields.iter().zip(values).map(|(f, v)| eq(f, v)).collect()
}

/// `lo <= value <= hi`.
fn between(value: &str, lo: i128, hi: i128) -> String {
    format!(
        "(and (<= {} {value}) (<= {value} {}))",
        smt::int(lo),
        smt::int(hi)
    )
}

/// The range of an integer of `width` bits.
fn bits_range(width: u32, signed: bool) -> (i128, i128) {
    let full = 1_i128.checked_shl(width).unwrap_or(i128::MAX);
    if signed {
        let half = full >> 1;
        (half.saturating_neg(), half.saturating_sub(1))
    } else {
        (0, full.saturating_sub(1))
    }
}
