//! Contracts in every build (§11.9, D-2531, D-2622).
//!
//! - The checker gives each function with `requires` clauses, and each
//!   type with an invariant, a check: an item of kind `Check` whose body
//!   holds the clauses. Lowered here ([`BodyCx::run_check`]), it is a
//!   function over the parameters, or over the new value, that returns
//!   `""` when every clause holds, else the message of the first that
//!   fails: `precondition failed: <text>` or `invariant failed: <text>`,
//!   with the `left:` and `right:` lines of a comparison (D-2339).
//! - A call that names a function with a check calls it after the
//!   arguments and before the call, and panics at the call with the
//!   message when it is not empty ([`BodyCx::check_requires`]). A local
//!   function's `requires` clauses are evaluated in place, at the call. A
//!   call that the checker swapped for a call-site constructor checks the
//!   clauses of the function written there, at its call site
//!   ([`thir::Body::call_sites`], D-2787).
//! - A construction of a value of a type with an invariant calls the
//!   type's check on the new value and panics at the construction
//!   ([`BodyCx::check_invariant`]).
//! - A function's `ensures` clauses are evaluated where it returns a
//!   value, with the arguments of the call, and a failure panics at the
//!   start of the clause's condition ([`BodyCx::check_ensures_word`]). A self
//!   tail call jumps back to the start with the new arguments, so the
//!   clauses are checked once, against the outermost call's arguments
//!   (D-2333); a tail call to another function or a function value
//!   leaves without the check (D-2533), and a self call modulo cons
//!   checks the finished value once (D-2625).
//! - Each check runs between [`RuntimeFn::ContractEnter`] and
//!   [`RuntimeFn::ContractExit`]: inside a check made inside a check, no
//!   check runs (D-2575, D-2623).

use cheby_diag::Span;
use cheby_iface::{
    DefId, DefKind, Ice, InterfaceCheck, ItemSig, PackageId, ParamIdx, Ty, TyKind, checked_fn,
};
use cheby_resolve::LocalId;
use cheby_types::thir::{self, Callee as ThirCallee, ExprId, ExprKind, Pat};

use crate::ir::{BlockId, Callee, FnKey, Local, Operand, RuntimeFn, Rvalue, Terminator};
use crate::lower::LowerCx;
use crate::lower::body::{BodyCx, copies_checked};
use crate::lower::modcons::{ModCons, Target};
use crate::lower::refine::Fail;
use crate::repr::Repr;

/// How a parameter of the body being lowered was bound, so the `ensures`
/// clauses can see the call's own arguments after a self tail call bound
/// them anew.
#[derive(Clone, Copy, Debug)]
pub(super) enum ParamBinding<'a> {
    /// A top-level function's parameter: a THIR local and its MIR local.
    Local(LocalId, Local),
    /// A closure's or local function's parameter: its pattern and the
    /// uniform word it was matched against.
    Pat(&'a Pat, Local),
}

/// The function a body belongs to, for the `ensures` clauses.
#[derive(Clone, Debug, Default)]
pub(super) struct Frame<'a> {
    /// The function whose self calls a self tail call names.
    pub(super) target: Option<Target>,
    /// The parameters, as the body bound them first.
    pub(super) params: Vec<ParamBinding<'a>>,
}

/// The `ensures` clauses of the body being lowered.
#[derive(Clone, Debug)]
pub(super) struct Ensures<'a> {
    pub(super) clauses: &'a [thir::Ensures],
    /// The refined aliases of the return type, checked before the clauses
    /// (D-2523, D-2555).
    pub(super) ret: Option<&'a thir::Refined>,
    /// The block a self tail call jumps to, with the new arguments as its
    /// parameters, when the function has a target.
    pub(super) header: Option<BlockId>,
    /// Whether the header takes the new packages after the arguments.
    pub(super) header_dicts: bool,
    /// The parameters as the call bound them.
    pub(super) params: Vec<ParamBinding<'a>>,
    /// The packages of the bounds as the call bound them, by their index in
    /// [`BodyCx::dict_params`]. A self call can have others (D-3073).
    pub(super) dicts: Vec<Option<Local>>,
}

/// Whether a call of `def` has something to check first: its `requires`
/// clauses, or the refined aliases of its parameters (D-2622, D-2719).
pub(super) fn has_requires(cx: &LowerCx<'_>, def: DefId) -> Result<bool, Ice> {
    Ok(matches!(
        &cx.defs.item(def)?.sig,
        ItemSig::Fn(sig) if sig.contract.as_ref().is_some_and(|c| c.check.is_some())
    ))
}

/// Whether an operator, or a call through a bound or `dyn`, leaves the
/// clauses of the function `def` to the function: one of std's, which panics
/// on its own when a clause does not hold (D-2341, D-2787).
pub(super) fn panics_itself(cx: &LowerCx<'_>, def: DefId) -> Result<bool, Ice> {
    Ok(cx.defs.modules.try_get(def.module)?.package == PackageId::STD)
}

/// The function that a package of an interface holds for the type's function
/// `def`: the function itself, or for one with `requires` clauses
/// `<function>$checked`, which checks them at every call through the package
/// (D-2952). Std's functions check no clause there: each panics on its own
/// when its clause does not hold, and `div` and `rem` of the numbers with the
/// message of the operator (D-2787).
pub(super) fn package_fn(cx: &LowerCx<'_>, def: DefId) -> Result<DefId, Ice> {
    if !has_requires(cx, def)? || panics_itself(cx, def)? {
        return Ok(def);
    }
    let names = &cx.defs.globals.names;
    let name = names.get(cx.defs.item(def)?.name);
    cx.defs
        .interface(def.module)
        .ok_or_else(|| Ice::new("a function with clauses in a module without an interface"))?
        .items
        .iter_enumerated()
        .find(|(_, item)| {
            item.kind == DefKind::Check && checked_fn(names.get(item.name)) == Some(name)
        })
        .map(|(index, _)| DefId::new(def.module, index))
        .ok_or_else(|| Ice::new("a function with clauses without its checked one"))
}

impl<'a> BodyCx<'a, '_> {
    /// Whether this body is the check of a contract or an invariant. The
    /// function that wraps a value of an interface function (D-2903) is
    /// lowered as any other function, and so is the one that checks a
    /// function's clauses and calls it (D-2952) by [`Self::run_checked`].
    pub(super) fn is_check_body(&self) -> Result<bool, Ice> {
        let FnKey::Item(def) = self.b.key() else {
            return Ok(false);
        };
        let item = self.cx.defs.item(def)?;
        let name = self.cx.defs.globals.names.get(item.name);
        Ok(item.kind == DefKind::Check
            && checked_fn(name).is_none()
            && !InterfaceCheck::of(name).is_some_and(InterfaceCheck::wraps))
    }

    /// The function that this body checks the `requires` clauses of and then
    /// calls, when it is the one that packages hold in its place (D-2952).
    pub(super) fn checked_target(&self) -> Result<Option<DefId>, Ice> {
        let FnKey::Item(def) = self.b.key() else {
            return Ok(None);
        };
        let item = self.cx.defs.item(def)?;
        if item.kind != DefKind::Check {
            return Ok(None);
        }
        let names = &self.cx.defs.globals.names;
        let Some(target) = checked_fn(names.get(item.name)) else {
            return Ok(None);
        };
        let iface = self
            .cx
            .defs
            .interface(def.module)
            .ok_or_else(|| Ice::new("a checked function in a module without an interface"))?;
        iface
            .items
            .iter_enumerated()
            .find(|(_, item)| item.kind == DefKind::Fn && names.get(item.name) == target)
            .map(|(index, _)| Some(DefId::new(def.module, index)))
            .ok_or_else(|| Ice::new("a checked function without its function"))
    }

    /// The body of the function that packages hold in place of `target`
    /// (D-2952): the refined aliases of the parameters and the `requires`
    /// clauses in `value`, each of which panics where it is written, as an
    /// interface's do (D-2862), then the tail call.
    pub(super) fn run_checked(&mut self, target: DefId, value: ExprId) -> Result<(), Ice> {
        let e = self.expr_data(value)?;
        let ExprKind::Contracted { contract, .. } = &e.kind else {
            return Err(Ice::new("a checked function without its clauses"));
        };
        let params = &self.body.params;
        self.guarded(|cx| {
            for (refined, &param) in contract.params.iter().zip(params) {
                let Some(refined) = refined else { continue };
                let ty = cx
                    .body
                    .local(param)
                    .ok_or_else(|| Ice::new("a parameter without its local"))?
                    .ty;
                let value = cx.lookup(param)?;
                let repr = cx.repr_of(ty);
                let fail = Fail::Panic {
                    word: "precondition failed",
                    span: refined.span,
                };
                cx.walk_refined(value, repr, refined, fail)?;
            }
            for clause in &contract.requires {
                let panic_here = |cx: &mut Self, text: Local, span: Span| {
                    let loc = cx.location_id(span)?;
                    cx.terminate(Terminator::Panic {
                        kind: crate::ir::PanicKind::Assert,
                        message: Some(Operand::Local(text)),
                        loc,
                    })
                };
                if cx
                    .checked_condition(
                        clause.cond,
                        clause.message,
                        "precondition failed",
                        panic_here,
                    )?
                    .is_none()
                {
                    return Ok(None);
                }
            }
            Ok(Some(()))
        })?;
        let mut args = Vec::with_capacity(self.dict_params.len().saturating_add(params.len()));
        for dict in &self.dict_params {
            let dict = dict.ok_or_else(|| Ice::new("a checked function without a dictionary"))?;
            args.push(Operand::Local(dict));
        }
        for &param in params {
            args.push(self.lookup(param)?);
        }
        self.terminate(Terminator::TailCall {
            callee: Callee::Direct(target),
            args,
        })
    }

    /// The name of the refined alias whose condition this body checks, if
    /// it is the check of one (D-2675).
    fn refinement_alias(&self) -> Result<Option<String>, Ice> {
        let FnKey::Item(def) = self.b.key() else {
            return Ok(None);
        };
        let name = self.cx.defs.item(def)?.name;
        let Some(iface) = self.cx.defs.interface(def.module) else {
            return Ok(None);
        };
        Ok(iface.items.iter().find_map(|item| match &item.sig {
            ItemSig::Alias(alias) if alias.refinement.as_ref().is_some_and(|r| r.check == name) => {
                Some(self.cx.defs.globals.names.get(item.name).to_owned())
            }
            ItemSig::Fn(_)
            | ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }))
    }

    /// The check item named `name` in the module of `owner`.
    pub(super) fn check_named(&self, owner: DefId, name: cheby_iface::Name) -> Result<DefId, Ice> {
        let iface = self
            .cx
            .defs
            .interface(owner.module)
            .ok_or_else(|| Ice::new("a contract's check in a module without an interface"))?;
        iface
            .items
            .iter_enumerated()
            .find(|(_, item)| item.kind == DefKind::Check && item.name == name)
            .map(|(index, _)| DefId::new(owner.module, index))
            .ok_or_else(|| Ice::new("a contract's check missing from its module"))
    }

    /// The check of the `requires` clauses of the function `def`, if it
    /// has any.
    pub(super) fn requires_check_of(&self, def: DefId) -> Result<Option<DefId>, Ice> {
        let item = self.cx.defs.item(def)?;
        let ItemSig::Fn(sig) = &item.sig else {
            return Ok(None);
        };
        match sig.contract.as_ref().and_then(|c| c.check) {
            Some(name) => self.check_named(def, name).map(Some),
            None => Ok(None),
        }
    }

    /// The check of every construction of a value of `ty`, of its
    /// invariant and of the refined aliases of its fields (D-2719), if it
    /// has one.
    fn invariant_check_of(&self, ty: Ty) -> Result<Option<DefId>, Ice> {
        let TyKind::Named { def, .. } = self.cx.defs.globals.types.kind(ty) else {
            return Ok(None);
        };
        self.check_of_type(*def)
    }

    /// The check of every construction of a value of the type `def`, as
    /// [`Self::invariant_check_of`] gives it.
    fn check_of_type(&self, def: DefId) -> Result<Option<DefId>, Ice> {
        if def.module == cheby_iface::ModuleId::BUILTIN {
            return Ok(None);
        }
        let ItemSig::Type(t) = &self.cx.defs.item(def)?.sig else {
            return Ok(None);
        };
        match t.check {
            Some(check) => self.check_named(def, check).map(Some),
            None => Ok(None),
        }
    }

    /// Runs `check`, which leaves the block it started in, between
    /// [`RuntimeFn::ContractEnter`] and [`RuntimeFn::ContractExit`]: not
    /// at all inside a check made inside a check (D-2575). Returns in the
    /// block after it.
    pub(super) fn guarded(
        &mut self,
        check: impl FnOnce(&mut Self) -> Result<Option<()>, Ice>,
    ) -> Result<Option<()>, Ice> {
        let enter = self
            .b
            .call_runtime(RuntimeFn::ContractEnter, Vec::new())?
            .ok_or_else(|| Ice::new("contract_enter without a result"))?;
        let run = self.new_block()?;
        let after = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(enter),
            then_: run,
            else_: after,
        })?;
        self.switch_to(run)?;
        if check(self)?.is_some() {
            self.b.call_runtime(RuntimeFn::ContractExit, Vec::new())?;
            self.goto(after, Vec::new())?;
        }
        self.switch_to(after)?;
        Ok(Some(()))
    }

    /// Calls `check`, a contract's check, with `args`, and panics at
    /// `span` with its message when the message is not empty.
    fn call_check(&mut self, check: DefId, args: Vec<Operand>, span: Span) -> Result<(), Ice> {
        let message = self.define_result(
            Repr::Value,
            Ty::STRING,
            Rvalue::Call {
                callee: Callee::Direct(check),
                args,
            },
        )?;
        let empty = self.string_const("")?;
        let holds = self
            .b
            .call_runtime(RuntimeFn::StrEq, vec![Operand::Local(message), empty])?
            .ok_or_else(|| Ice::new("str_eq without a result"))?;
        let pass = self.new_block()?;
        let fail = self.new_block()?;
        self.terminate(Terminator::Branch {
            cond: Operand::Local(holds),
            then_: pass,
            else_: fail,
        })?;
        self.switch_to(fail)?;
        let loc = self.location_id(span)?;
        self.terminate(Terminator::Panic {
            kind: crate::ir::PanicKind::Assert,
            message: Some(Operand::Local(message)),
            loc,
        })?;
        self.switch_to(pass)
    }

    /// The function that the call `call` names, when the checker swapped
    /// it for its call-site constructor and the function has `requires`
    /// clauses (D-1628, D-2787).
    pub(super) fn call_site_written(&self, call: ExprId) -> Option<DefId> {
        self.body
            .call_sites
            .iter()
            .find(|c| c.call == call)
            .map(|c| c.written)
    }

    /// The call site of a call-site call with arguments `args`: the place
    /// of its three last arguments, the start of the path that names the
    /// function (D-1629).
    pub(super) fn call_site_place(&self, args: &[ExprId]) -> Result<Span, Ice> {
        let last = args
            .last()
            .ok_or_else(|| Ice::new("a call-site call without arguments"))?;
        Ok(self.expr_data(*last)?.span)
    }

    /// The `requires` check of a call at `span` of the function `def`
    /// with dictionaries `dicts` and arguments `args`, as the call takes
    /// them (D-2331).
    pub(super) fn check_requires(
        &mut self,
        def: DefId,
        dicts: &[Operand],
        args: &[Operand],
        span: Span,
    ) -> Result<(), Ice> {
        let Some(check) = self.requires_check_of(def)? else {
            return Ok(());
        };
        self.cx.defs.replaced(check)?;
        let mut all = dicts.to_vec();
        all.extend(args.iter().cloned());
        self.guarded(|cx| cx.call_check(check, all, span).map(Some))?;
        Ok(())
    }

    /// The invariant check of `value`, a new value of `ty` in its type's
    /// representation, built by the expression `built` at `span` (D-2335),
    /// unless it is proved (D-2536).
    pub(super) fn check_invariant(
        &mut self,
        value: &Operand,
        built: ExprId,
        ty: Ty,
        span: Span,
    ) -> Result<(), Ice> {
        if self.proves_construction(built) {
            return Ok(());
        }
        let body = self.body;
        if let Some(ExprKind::RecordUpdate { fields, .. }) = body.expr(built).map(|e| &e.kind)
            && fields
                .iter()
                .any(|f| copies_checked(self.cx, f.steps().skip(1)))
        {
            let steps: Vec<Vec<_>> = fields.iter().map(|f| f.steps().collect()).collect();
            let paths: Vec<_> = steps.iter().map(Vec::as_slice).collect();
            let whole = self.base_local(value.clone())?;
            self.check_copies(whole, &paths, span)?;
        }
        let Some(check) = self.invariant_check_of(ty)? else {
            return Ok(());
        };
        self.cx.defs.replaced(check)?;
        let word = self.to_uniform(value.clone(), ty)?;
        self.guarded(|cx| cx.call_check(check, vec![word], span).map(Some))?;
        Ok(())
    }

    /// The check of `value`, a copy that a field path of a record update at
    /// `span` made of a value of the type `def`: a construction of that type
    /// too, though no expression has its type (D-2335, D-2894).
    pub(super) fn check_copy(
        &mut self,
        value: &Operand,
        def: DefId,
        span: Span,
    ) -> Result<(), Ice> {
        let Some(check) = self.check_of_type(def)? else {
            return Ok(());
        };
        self.cx.defs.replaced(check)?;
        self.guarded(|cx| cx.call_check(check, vec![value.clone()], span).map(Some))?;
        Ok(())
    }

    /// The body of a contract's check (D-2622): its `requires` clauses
    /// over the parameters, or the invariant over the parameter, each
    /// returning its message when it fails, then `""`.
    pub(super) fn run_check(&mut self, value: ExprId) -> Result<(), Ice> {
        if let Some(ensures) = self.interface_check()? {
            return self.run_interface_check(value, ensures);
        }
        let e = self.expr_data(value)?;
        let ExprKind::Contracted { contract, .. } = &e.kind else {
            return Err(Ice::new("a contract's check without its clauses"));
        };
        let return_message = |cx: &mut Self, text: Local, _span: Span| {
            let word = cx.to_uniform(Operand::Local(text), Ty::STRING)?;
            cx.terminate(Terminator::Return(word))
        };
        // The refined aliases of the parameters, in order, then the
        // `requires` clauses (D-2555).
        let body = self.body;
        for (refined, &param) in contract.params.iter().zip(&body.params) {
            let Some(refined) = refined else { continue };
            let ty = body
                .local(param)
                .ok_or_else(|| Ice::new("a parameter without its local"))?
                .ty;
            let value = self.lookup(param)?;
            let repr = self.repr_of(ty);
            let fail = Fail::Return {
                word: "precondition failed",
            };
            self.walk_refined(value, repr, refined, fail)?;
        }
        for clause in &contract.requires {
            if self
                .checked_condition(
                    clause.cond,
                    clause.message,
                    "precondition failed",
                    return_message,
                )?
                .is_none()
            {
                return Ok(());
            }
        }
        // The check of a refined alias's condition says `Alias: <condition>`,
        // or the `as` message alone, which the place that checks the alias
        // puts after its own word (D-2530).
        let alias = self.refinement_alias()?;
        let (prefix, prefix_message) = match &alias {
            Some(name) => (name.as_str(), false),
            None => ("invariant failed", true),
        };
        if !contract.ensures.is_empty() || !contract.fields.is_empty() {
            let param = self
                .body
                .params
                .first()
                .copied()
                .ok_or_else(|| Ice::new("an invariant's check without its value"))?;
            let ty = self
                .body
                .local(param)
                .ok_or_else(|| Ice::new("an invariant's value without its local"))?
                .ty;
            let value = self.lookup(param)?;
            let word = self.to_uniform(value, ty)?;
            // The refined aliases of the fields, in field order, then the
            // invariant (D-2555, D-2719).
            self.check_fields(word.clone(), &contract.fields)?;
            for clause in &contract.ensures {
                self.bind_param(&clause.pat, word.clone())?;
                if self
                    .checked_condition_as(
                        clause.cond,
                        clause.message,
                        prefix,
                        prefix_message,
                        return_message,
                    )?
                    .is_none()
                {
                    return Ok(());
                }
            }
        }
        let empty = self.string_const("")?;
        let word = self.to_uniform(empty, Ty::STRING)?;
        self.terminate(Terminator::Return(word))
    }

    /// Whether this body is a check of an interface function's contract,
    /// and then whether of its `ensures` clauses (D-2861).
    fn interface_check(&self) -> Result<Option<bool>, Ice> {
        let FnKey::Item(def) = self.b.key() else {
            return Ok(None);
        };
        let name = self.cx.defs.item(def)?.name;
        let Some(iface) = self.cx.defs.interface(def.module) else {
            return Ok(None);
        };
        Ok(iface.items.iter().find_map(|item| match &item.sig {
            ItemSig::InterfaceFn(sig) => sig.contract.as_ref().and_then(|c| {
                if c.check == Some(name) {
                    Some(false)
                } else if c.ensures_check == Some(name) {
                    Some(true)
                } else {
                    None
                }
            }),
            ItemSig::Fn(_)
            | ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }))
    }

    /// The body of a check of an interface function's contract (D-2861):
    /// over its parameters, the refined aliases of the parameters, then
    /// the `requires` clauses, or over the result too, the refined alias of
    /// the return type, then the `ensures` clauses, then `""`. A failure
    /// panics here, at the written type or at the start of the clause's
    /// condition, in the interface (D-2862). Its last parameter says to
    /// leave out the clauses that call through `Self`'s package, whose
    /// functions reach foreign code (D-2574, D-2864).
    fn run_interface_check(&mut self, value: ExprId, ensures: bool) -> Result<(), Ice> {
        let e = self.expr_data(value)?;
        let ExprKind::Contracted { contract, .. } = &e.kind else {
            return Err(Ice::new("an interface's check without its clauses"));
        };
        let body = self.body;
        let (&omit, rest) = body
            .params
            .split_last()
            .ok_or_else(|| Ice::new("an interface's check without its parameters"))?;
        let omit = self.lookup(omit)?;
        let word = if ensures {
            "postcondition failed"
        } else {
            "precondition failed"
        };
        if ensures {
            let &result = rest
                .last()
                .ok_or_else(|| Ice::new("an interface's check without its result"))?;
            let ty = body
                .local(result)
                .ok_or_else(|| Ice::new("a result without its local"))?
                .ty;
            let value = self.lookup(result)?;
            let result = self.to_uniform(value, ty)?;
            if let Some(ret) = &contract.ret {
                let fail = Fail::Panic {
                    word,
                    span: ret.span,
                };
                self.walk_refined(result.clone(), Repr::Value, ret, fail)?;
            }
            for clause in &contract.ensures {
                self.bind_param(&clause.pat, result.clone())?;
                self.interface_clause(clause.cond, clause.message, word, &omit)?;
            }
        } else {
            for (refined, &param) in contract.params.iter().zip(rest) {
                let Some(refined) = refined else { continue };
                let ty = body
                    .local(param)
                    .ok_or_else(|| Ice::new("a parameter without its local"))?
                    .ty;
                let value = self.lookup(param)?;
                let repr = self.repr_of(ty);
                let fail = Fail::Panic {
                    word,
                    span: refined.span,
                };
                self.walk_refined(value, repr, refined, fail)?;
            }
            for clause in &contract.requires {
                self.interface_clause(clause.cond, clause.message, word, &omit)?;
            }
        }
        let empty = self.string_const("")?;
        let word = self.to_uniform(empty, Ty::STRING)?;
        self.terminate(Terminator::Return(word))
    }

    /// One clause of an interface's check, which panics at the start of
    /// its condition when it fails (D-2862), and which `omit` skips when
    /// it calls through `Self`'s package (D-2864). Continues in the block
    /// after it.
    fn interface_clause(
        &mut self,
        cond: ExprId,
        message: Option<ExprId>,
        word: &str,
        omit: &Operand,
    ) -> Result<(), Ice> {
        let panic_here = |cx: &mut Self, text: Local, span: Span| {
            let loc = cx.location_id(span)?;
            cx.terminate(Terminator::Panic {
                kind: crate::ir::PanicKind::Assert,
                message: Some(Operand::Local(text)),
                loc,
            })
        };
        let after = self.new_block()?;
        if self.through_self(cond)? {
            let run = self.new_block()?;
            self.terminate(Terminator::Branch {
                cond: omit.clone(),
                then_: after,
                else_: run,
            })?;
            self.switch_to(run)?;
        }
        if self
            .checked_condition(cond, message, word, panic_here)?
            .is_some()
        {
            self.goto(after, Vec::new())?;
        }
        self.switch_to(after)
    }

    /// Whether the condition `cond` calls through `Self`'s package, or
    /// passes it on (D-2864).
    fn through_self(&self, cond: ExprId) -> Result<bool, Ice> {
        fn names_self(dict: &thir::Dict) -> bool {
            match dict {
                thir::Dict::Param { param, .. } => *param == ParamIdx::from_u32(0),
                thir::Dict::Impl { fns, .. } => fns.iter().any(|f| f.dicts.iter().any(names_self)),
                thir::Dict::Embedded { of, .. } => names_self(of),
                thir::Dict::Tuple { elems, .. } => elems.iter().any(names_self),
                thir::Dict::Dyn { .. } => false,
            }
        }
        for id in crate::lower::closure::subtree(self.body, cond)? {
            let e = self.expr_data(id)?;
            if thir::held_dicts(&e.kind).into_iter().any(names_self) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A function's body with its contract (fn mode): the `requires`
    /// clauses are the caller's, and the `ensures` clauses are checked
    /// where the body returns. `tail` is always true here.
    pub(super) fn contracted(
        &mut self,
        body: ExprId,
        contract: &'a thir::Contract,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        if (contract.ensures.is_empty() && contract.ret.is_none())
            || !tail
            || self.ensures.is_some()
        {
            self.wrap_params(contract, None)?;
            return self.expr(body, tail);
        }
        // The clone of a function with calls modulo cons takes the
        // outermost call's arguments after its own, and checks the value
        // it finishes against them (D-2625).
        if self.mc.as_ref().is_some_and(ModCons::is_clone) {
            let mut carried = Vec::with_capacity(self.frame.params.len());
            for binding in self.frame.params.clone() {
                carried.push(match binding {
                    ParamBinding::Local(id, _) => {
                        let ty = self
                            .body
                            .local(id)
                            .ok_or_else(|| Ice::new("a parameter without its local"))?
                            .ty;
                        let repr = self.repr_of(ty);
                        ParamBinding::Local(id, self.b.add_param(repr, None, None)?)
                    }
                    ParamBinding::Pat(pat, _) => {
                        ParamBinding::Pat(pat, self.b.add_param(Repr::Value, None, None)?)
                    }
                });
            }
            // Its packages too: a self call can give the clone others (D-3073).
            let mut dicts = self.dict_params.clone();
            if self.carries_packages() {
                for slot in dicts.iter_mut().flatten() {
                    *slot = self.b.add_param(Repr::Value, None, None)?;
                }
            }
            self.ensures = Some(Ensures {
                clauses: &contract.ensures,
                ret: contract.ret.as_ref(),
                header: None,
                header_dicts: false,
                params: carried,
                dicts,
            });
            self.wrap_params(contract, None)?;
            return self.expr(body, tail);
        }
        let params = self.frame.params.clone();
        let dicts = self.dict_params.clone();
        let header_dicts = self.calls_itself_at_other_types()?;
        // A self tail call jumps to a header that binds the parameters
        // anew (D-2333).
        let header = if self.frame.target.is_some() {
            let header = self.new_block()?;
            let mut args = Vec::with_capacity(params.len());
            let mut fresh = Vec::with_capacity(params.len());
            for binding in &params {
                let (local, repr) = match *binding {
                    ParamBinding::Local(id, l) => {
                        let ty = self
                            .body
                            .local(id)
                            .ok_or_else(|| Ice::new("a parameter without its local"))?
                            .ty;
                        (l, self.repr_of(ty))
                    }
                    ParamBinding::Pat(_, l) => (l, Repr::Value),
                };
                args.push(Operand::Local(local));
                fresh.push(self.block_param(header, repr)?);
            }
            if header_dicts {
                args.extend(dicts.iter().flatten().map(|&dict| Operand::Local(dict)));
                for i in 0..dicts.len() {
                    let new = self.block_param(header, Repr::Value)?;
                    if let Some(slot) = self.dict_params.get_mut(i) {
                        *slot = Some(new);
                    }
                }
            }
            self.goto(header, args)?;
            self.switch_to(header)?;
            for (binding, &new) in params.iter().zip(&fresh) {
                match *binding {
                    ParamBinding::Local(id, _) => self.bind(id, new)?,
                    ParamBinding::Pat(pat, _) => self.bind_param(pat, Operand::Local(new))?,
                }
            }
            // After the header, so a self jump's arguments are wrapped
            // too (D-2820).
            self.wrap_params(contract, Some(&fresh))?;
            Some(header)
        } else {
            self.wrap_params(contract, None)?;
            None
        };
        self.ensures = Some(Ensures {
            clauses: &contract.ensures,
            ret: contract.ret.as_ref(),
            header,
            header_dicts,
            params,
            dicts,
        });
        self.expr(body, tail)
    }

    /// Wraps the function values of the parameters whose written types say
    /// so, where the function is entered (D-2525, D-2820), and binds each
    /// parameter to its wrapped value: `fresh` holds the parameters' values
    /// after a self jump's header, else they are the frame's.
    pub(super) fn wrap_params(
        &mut self,
        contract: &thir::Contract,
        fresh: Option<&[Local]>,
    ) -> Result<(), Ice> {
        if !contract
            .params
            .iter()
            .flatten()
            .any(|r| r.shape.wraps_functions())
        {
            return Ok(());
        }
        let params = self.frame.params.clone();
        for (i, (binding, refined)) in params.iter().zip(contract.params.iter()).enumerate() {
            let Some(refined) = refined.as_ref().filter(|r| r.shape.wraps_functions()) else {
                continue;
            };
            let (current, repr) = match *binding {
                ParamBinding::Local(id, l) => {
                    let ty = self
                        .body
                        .local(id)
                        .ok_or_else(|| Ice::new("a parameter without its local"))?
                        .ty;
                    (l, self.repr_of(ty))
                }
                ParamBinding::Pat(_, l) => (l, Repr::Value),
            };
            let current = fresh.and_then(|f| f.get(i).copied()).unwrap_or(current);
            let wrapped =
                self.wrap_value(Operand::Local(current), repr, &refined.shape, refined.span)?;
            match *binding {
                ParamBinding::Local(id, _) => {
                    let local = self.define(repr, Rvalue::Use(wrapped))?;
                    self.bind(id, local)?;
                }
                ParamBinding::Pat(pat, _) => self.bind_param(pat, wrapped)?,
            }
        }
        Ok(())
    }

    /// `word`, the value a function returns, with its function values
    /// wrapped where the return type says so (D-2820): before the checks of
    /// the `ensures` clauses, and not on a tail call of another function,
    /// which skips them (D-2533).
    pub(super) fn wrap_return(&mut self, word: Operand) -> Result<Operand, Ice> {
        let Some(ret) = self.ensures.as_ref().and_then(|e| e.ret) else {
            return Ok(word);
        };
        if !ret.shape.wraps_functions() {
            return Ok(word);
        }
        self.with_outer_packages(|cx| cx.wrap_value(word, Repr::Value, &ret.shape, ret.span))
    }

    /// Whether a call modulo cons hands the clone the packages of the
    /// outermost call. The self calls of a local function have those of the
    /// function around it.
    fn carries_packages(&self) -> bool {
        self.mc.as_ref().is_some_and(ModCons::is_of_item)
    }

    /// Runs `f`, which checks the result, with the packages of the call that
    /// the result is checked for: in the clone, the outermost one's (D-3073).
    fn with_outer_packages<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, Ice>,
    ) -> Result<T, Ice> {
        let Some(dicts) = self.ensures.as_ref().map(|e| e.dicts.clone()) else {
            return f(self);
        };
        let own = std::mem::replace(&mut self.dict_params, dicts);
        let result = f(self);
        self.dict_params = own;
        result
    }

    /// Whether the body of a top-level function with bounds calls the function
    /// with type arguments that are not its own parameters, so a self call can
    /// have other packages than the call it is made in.
    fn calls_itself_at_other_types(&self) -> Result<bool, Ice> {
        let Some(Target::Item(own)) = self.frame.target else {
            return Ok(false);
        };
        if self.dict_params.is_empty() {
            return Ok(false);
        }
        let types = &self.cx.defs.globals.types;
        for id in self.body.exprs.indices() {
            if let ExprKind::Call {
                callee: ThirCallee::Fn { def, ty_args, .. },
                ..
            } = &self.expr_data(id)?.kind
                && *def == own
                && !(0_u32..)
                    .zip(ty_args)
                    .all(|(i, &t)| t == types.param(ParamIdx::from_u32(i)))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a call of `callee` in tail position is a self tail call of a
    /// function with `ensures` clauses, which jumps to the header (D-2333),
    /// whatever its type arguments are (D-3073).
    pub(super) fn is_self_jump(&self, callee: &ThirCallee, tail: bool) -> Result<bool, Ice> {
        let Some(Ensures {
            header: Some(_), ..
        }) = &self.ensures
        else {
            return Ok(false);
        };
        if !self.tail_exit(tail) {
            return Ok(false);
        }
        Ok(match (callee, self.frame.target) {
            (ThirCallee::Fn { def, .. }, Some(Target::Item(own))) => *def == own,
            (ThirCallee::Value(c), Some(Target::Local(own))) => matches!(
                self.expr_data(*c)?.kind,
                ExprKind::SelfRef { local } if local == own
            ),
            _ => false,
        })
    }

    /// A self tail call's jump to the header with `args`, and with the
    /// packages `dicts` where the header takes them.
    pub(super) fn self_jump(
        &mut self,
        mut args: Vec<Operand>,
        dicts: Vec<Operand>,
    ) -> Result<Option<Operand>, Ice> {
        let Some(Ensures {
            header: Some(header),
            header_dicts,
            ..
        }) = &self.ensures
        else {
            return Err(Ice::new("a self jump without its header"));
        };
        let header = *header;
        if *header_dicts {
            args.extend(dicts);
        }
        self.goto(header, args)?;
        Ok(None)
    }

    /// The `ensures` clauses' check of `word`, the result as a uniform
    /// word, before the body returns it. Nothing when the body has none.
    pub(super) fn check_ensures_word(&mut self, word: &Operand) -> Result<(), Ice> {
        let Some(ensures) = self.ensures.clone() else {
            return Ok(());
        };
        self.with_outer_packages(|cx| cx.check_result(word, &ensures))
    }

    /// [`BodyCx::check_ensures_word`] with the packages of the call that
    /// `word` is the result of.
    fn check_result(&mut self, word: &Operand, ensures: &Ensures<'a>) -> Result<(), Ice> {
        self.guarded(|cx| {
            // The refined aliases of the return type, then the clauses
            // (D-2555), each located at what it checks (D-2554).
            if let Some(ret) = ensures.ret {
                let fail = Fail::Panic {
                    word: "postcondition failed",
                    span: ret.span,
                };
                cx.walk_refined(word.clone(), Repr::Value, ret, fail)?;
            }
            let saved = cx.locals.clone();
            for binding in &ensures.params {
                match *binding {
                    ParamBinding::Local(id, l) => cx.bind(id, l)?,
                    ParamBinding::Pat(pat, l) => cx.bind_param(pat, Operand::Local(l))?,
                }
            }
            for clause in ensures.clauses {
                cx.bind_param(&clause.pat, word.clone())?;
                let panic_here = |cx: &mut Self, text: Local, span: Span| {
                    let loc = cx.location_id(span)?;
                    cx.terminate(Terminator::Panic {
                        kind: crate::ir::PanicKind::Assert,
                        message: Some(Operand::Local(text)),
                        loc,
                    })
                };
                if cx
                    .checked_condition(
                        clause.cond,
                        clause.message,
                        "postcondition failed",
                        panic_here,
                    )?
                    .is_none()
                {
                    cx.locals = saved;
                    return Ok(None);
                }
            }
            cx.locals = saved;
            Ok(Some(()))
        })?;
        Ok(())
    }

    /// The arguments of the outermost call, then its packages (D-3073), that
    /// a call modulo cons hands to the clone after its own, so the clone
    /// checks the `ensures` clauses against them when it finishes the value
    /// (D-2625). None without `ensures` clauses.
    pub(super) fn carried_args(&self) -> Vec<Operand> {
        let Some(e) = &self.ensures else {
            return Vec::new();
        };
        let args = e.params.iter().map(|binding| match *binding {
            ParamBinding::Local(_, l) | ParamBinding::Pat(_, l) => l,
        });
        let dicts = e.dicts.iter().flatten().copied();
        let dicts = dicts.filter(|_| self.carries_packages());
        args.chain(dicts).map(Operand::Local).collect()
    }

    /// Whether a call of the local `own` has something to check first: it is a
    /// local function with `requires` clauses or parameters of refined types.
    pub(super) fn local_checks(&self, own: LocalId) -> bool {
        self.contracts.get(&own).is_some_and(|(_, contract)| {
            !contract.requires.is_empty() || contract.params.iter().any(Option::is_some)
        })
    }

    /// The `requires` clauses of a call at `span` of the local function
    /// `own`, with `args` as uniform words: evaluated in place, with the
    /// function's parameters bound to the arguments (D-2331). Nothing when
    /// it has none. A closure that makes the call captured the outer locals
    /// the clauses use (D-2897).
    pub(super) fn check_local_requires(
        &mut self,
        own: LocalId,
        args: &[Operand],
        span: Span,
    ) -> Result<(), Ice> {
        if !self.local_checks(own) {
            return Ok(());
        }
        let Some(&(params, contract)) = self.contracts.get(&own) else {
            return Ok(());
        };
        let args = args.to_vec();
        self.guarded(|cx| {
            let saved = cx.locals.clone();
            for (param, arg) in params.iter().zip(&args) {
                cx.bind_param(&param.pat, arg.clone())?;
            }
            // The refined aliases of the parameters, in order, then the
            // clauses (D-2555), located at the call (D-2530).
            for (refined, arg) in contract.params.iter().zip(&args) {
                let Some(refined) = refined else { continue };
                let fail = Fail::Panic {
                    word: "precondition failed",
                    span,
                };
                cx.walk_refined(arg.clone(), Repr::Value, refined, fail)?;
            }
            let panic_at_call = |cx: &mut Self, text: Local, _span: Span| {
                let loc = cx.location_id(span)?;
                cx.terminate(Terminator::Panic {
                    kind: crate::ir::PanicKind::Assert,
                    message: Some(Operand::Local(text)),
                    loc,
                })
            };
            for clause in &contract.requires {
                if cx
                    .checked_condition(
                        clause.cond,
                        clause.message,
                        "precondition failed",
                        panic_at_call,
                    )?
                    .is_none()
                {
                    cx.locals = saved;
                    return Ok(None);
                }
            }
            cx.locals = saved;
            Ok(Some(()))
        })?;
        Ok(())
    }
}
