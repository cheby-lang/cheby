//! The values of functions with `requires` clauses (§11.9, D-2950).
//!
//! A call by name checks the clauses at the call. A call through a value
//! cannot, since it does not know the function, so the value does: where such
//! a function is named as a value, the program makes a closure that checks
//! the clauses on the arguments of each call, at the level of checks of
//! D-2575, and tail-calls the function. A clause that fails panics where the
//! function is named, as a function type of refined parameters does where it
//! is written (D-2821).
//!
//! - A top-level function: the closure calls the check of its clauses, the
//!   item `<function>$requires` (D-2622), and holds its dictionaries.
//! - A local function has no such item: the closure evaluates the clauses in
//!   place, as a call by name does (D-2331), so it holds the function and what
//!   its clauses capture (D-2951).
//!
//! A closure is an ordinary one in every later pass, so nothing that sees
//! through a function value to the function can lose the check: the constant
//! [`crate::ir::Const::FnValue`], which stands for the function itself, is
//! never made for one with clauses here. The packages of interfaces hold
//! `<function>$checked` instead ([`super::contract::package_fn`], D-2952).

use std::rc::Rc;

use cheby_diag::Span;
use cheby_iface::{DefId, Ice};
use cheby_resolve::LocalId;
use cheby_types::thir::ExprId;

use crate::abi::abi_sig;
use crate::ir::{Callee, Const, LayoutRef, Operand, Rvalue, Terminator};
use crate::lower::body::{BodyCx, new_builder};
use crate::lower::closure::{Captures, count, free_locals, owner_of};
use crate::lower::contract::Frame;
use crate::positions::VarScope;
use crate::repr::Repr;

impl BodyCx<'_, '_> {
    /// The value of the top-level function `def`, which has `requires`
    /// clauses, named by the expression `id` at `span`, with its lowered
    /// dictionaries `dicts`.
    pub(super) fn checked_fn_value(
        &mut self,
        id: ExprId,
        def: DefId,
        dicts: Vec<Operand>,
        span: Span,
    ) -> Result<Operand, Ice> {
        self.cx.defs.replaced(def)?;
        let layout = LayoutRef::Closure(count(dicts.len())?);
        let owner = owner_of(self.b.key())?;
        let key = if let Some(key) = self.pending.checked_value(owner, id) {
            key
        } else {
            let key = self.pending.closure_key(owner)?;
            self.pending.note_checked_value(owner, id, key);
            let b = new_builder(key, span, self.cx, self.pending)?;
            let saved = std::mem::replace(&mut self.b, b);
            let site = self.site.take();
            let made = self.checked_fn_body(def, layout, span);
            let done = std::mem::replace(&mut self.b, saved);
            self.site = site;
            made?;
            self.pending.add_function(done.finish()?);
            key
        };
        let mut fields = Vec::with_capacity(dicts.len().saturating_add(1));
        fields.push(Operand::Const(Const::Code(key)));
        fields.extend(dicts);
        let closure = self.define(Repr::Value, Rvalue::Alloc { layout, fields })?;
        Ok(Operand::Local(closure))
    }

    /// The code of [`Self::checked_fn_value`]: `self`, which holds the
    /// dictionaries, and one uniform word per parameter; the check of the
    /// clauses; and the tail call of `def`.
    fn checked_fn_body(&mut self, def: DefId, layout: LayoutRef, span: Span) -> Result<(), Ice> {
        let sig = self.cx.defs.fn_sig(def)?;
        let abi = abi_sig(sig, self.cx.defs.globals);
        let dicts = abi.params.len().saturating_sub(sig.params.len());
        let this = self.b.add_param(Repr::Value, None, None)?;
        let mut words = Vec::with_capacity(sig.params.len());
        for param in &sig.params {
            words.push((self.b.add_param(Repr::Value, None, None)?, param.ty));
        }
        let mut dict_ops = Vec::with_capacity(dicts);
        for n in 0..dicts {
            let field = count(n.saturating_add(1))?;
            let dict = self.define(
                Repr::Value,
                Rvalue::Field {
                    base: this,
                    layout,
                    field,
                },
            )?;
            dict_ops.push(Operand::Local(dict));
        }
        let mut args = Vec::with_capacity(words.len());
        for (&(word, ty), &repr) in words.iter().zip(abi.params.iter().skip(dicts)) {
            args.push(self.to_repr(Operand::Local(word), Repr::Value, repr, ty)?);
        }
        self.check_requires(def, &dict_ops, &args, span)?;
        dict_ops.extend(args);
        self.terminate(Terminator::TailCall {
            callee: Callee::Direct(def),
            args: dict_ops,
        })
    }

    /// The value of the local function `own`, which has `requires` clauses,
    /// named by the expression `id` at `span`.
    pub(super) fn checked_local(
        &mut self,
        id: ExprId,
        own: LocalId,
        span: Span,
    ) -> Result<Operand, Ice> {
        // The name uses the function itself and what its clauses use.
        let captures = free_locals(self.body, &self.contracts, &[], id, None)?;
        let dicts = self.dict_params_used(id)?;
        let layout = LayoutRef::Closure(count(captures.len().saturating_add(dicts.len()))?);
        let shape = Captures {
            layout,
            own: None,
            locals: &captures,
            dicts: &dicts,
        };
        let owner = owner_of(self.b.key())?;
        let key = if let Some(key) = self.pending.checked_value(owner, id) {
            key
        } else {
            let key = self.pending.closure_key(owner)?;
            self.pending.note_checked_value(owner, id, key);
            let b = new_builder(key, span, self.cx, self.pending)?;
            let mut inner = BodyCx {
                cx: self.cx,
                body: self.body,
                generics: self.generics,
                b,
                locals: vec![None; self.body.locals.len()],
                pending: &mut *self.pending,
                dict_params: vec![None; self.dict_params.len()],
                site: None,
                mc: None,
                scope: VarScope::WHOLE,
                frame: Frame::default(),
                ensures: None,
                contracts: Rc::clone(&self.contracts),
            };
            inner.checked_local_body(own, &shape, span)?;
            let code = inner.b.finish()?;
            self.pending.add_function(code);
            key
        };
        self.alloc_closure(key, &shape)
    }

    /// The code of [`Self::checked_local`]: `self`, which holds the captures
    /// `shape`, and one uniform word per parameter; the clauses; and the tail
    /// call of the local function.
    fn checked_local_body(
        &mut self,
        own: LocalId,
        shape: &Captures<'_>,
        span: Span,
    ) -> Result<(), Ice> {
        let arity = self
            .contracts
            .get(&own)
            .map(|(params, _)| params.len())
            .ok_or_else(|| Ice::new("a checked local function without its contract"))?;
        let this = self.b.add_param(Repr::Value, None, None)?;
        let mut args = Vec::with_capacity(arity);
        for _ in 0..arity {
            args.push(Operand::Local(self.b.add_param(Repr::Value, None, None)?));
        }
        self.bind_captures(this, shape)?;
        self.check_local_requires(own, &args, span)?;
        let Operand::Local(callee) = self.lookup(own)? else {
            return Err(Ice::new("a local function that is not a local"));
        };
        self.terminate(Terminator::TailCall {
            callee: Callee::Indirect(callee),
            args,
        })
    }
}
