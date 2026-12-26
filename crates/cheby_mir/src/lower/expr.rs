//! Expression dispatch, blocks and direct calls (D2): evaluation order
//! §5.15.1, tail position §5.15.2.
//!
//! [`BodyCx::expr`] sends each kind of expression to the method of the
//! file that owns it (plan §4.2). What the back end lowers here: locals,
//! blocks, and direct calls of top-level functions ([`BodyCx::call_fn`]),
//! with arguments and results converted between unboxed and uniform
//! representations at generic boundaries (D6, `coerce.rs`).

use cheby_iface::Ice;
use cheby_types::thir::{self, Callee as ThirCallee, ExprId, ExprKind};

use crate::abi::abi_sig;
use crate::ir::{Callee, Const, Operand, Rvalue, Terminator};
use crate::lower::body::{BodyCx, ScopeStart};
use crate::repr::Repr;

impl<'a> BodyCx<'a, '_> {
    /// Lowers `id`. In tail position (`tail`, §5.15.2) a call becomes the
    /// block's tail call and the result is `None`; `None` also means the
    /// block ended (the rest is unreachable).
    pub(super) fn expr(&mut self, id: ExprId, tail: bool) -> Result<Option<Operand>, Ice> {
        let e = self.expr_data(id)?;
        // While `e` is lowered, its span is the site of the allocations and
        // calls it makes itself (D-717); a subexpression sets its own and
        // gives this one back.
        let outer = self.site.replace(e.span);
        // Likewise its position is the one of the statements it emits
        // itself (D-938, D-1170).
        let outer_pos = self.enter_position(e.span)?;
        let lowered = if self.is_mod_cons_container(id, tail) {
            // A container on a path to a call modulo cons (D-2248).
            self.mod_cons_container(id, e, e.span)
        } else {
            self.expr_kind(id, e, tail)
        };
        self.site = outer;
        self.leave_position(outer_pos)?;
        lowered
    }

    /// [`BodyCx::expr`] by the kind of `e`.
    fn expr_kind(
        &mut self,
        id: ExprId,
        e: &'a thir::Expr,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let (ty, span) = (e.ty, e.span);
        match &e.kind {
            ExprKind::Lit(lit) => self.lit(lit, ty, span),
            ExprKind::Local(l) => self.local_value(id, *l, span),
            ExprKind::Ctor { ctor, .. } => self.unit_ctor(*ctor, id, ty, span),
            ExprKind::Call { callee, args } => self.call(id, callee, args, ty, span, tail),
            ExprKind::Block { stmts, tail: value } => self.block(stmts, *value, span, tail),
            ExprKind::FnRef { def, dicts, .. } => self.fn_ref(id, *def, dicts, span),
            ExprKind::ConstRef { def } => self.const_ref(*def, ty, span),
            ExprKind::Closure { params, body } => self.closure(params, *body, ty, span),
            ExprKind::LocalFn {
                local,
                params,
                body,
            } => self.local_fn(*local, params, *body, span),
            ExprKind::SelfRef { local } => self.local_value(id, *local, span),
            ExprKind::Case { subjects, arms, .. } => self.case(subjects, arms, ty, span, tail),
            ExprKind::Field {
                base,
                index_per_ctor,
                ..
            } => self.field(*base, index_per_ctor, ty, span),
            ExprKind::Record {
                ctor,
                ty_args,
                fields,
            } => self.record(*ctor, id, ty_args, fields, ty, span),
            ExprKind::RecordUpdate { base, fields } => {
                self.record_update(id, *base, fields, ty, span)
            }
            ExprKind::Tuple(elems) => self.tuple(elems, ty, span),
            ExprKind::List { items } => self.list(items, ty, span),
            ExprKind::Binary { op, lhs, rhs, imp } => {
                self.binary(*op, *lhs, *rhs, imp, ty, id, tail)
            }
            ExprKind::Not(operand) => self.not(*operand, ty, span),
            ExprKind::Neg { operand, imp } => self.neg(*operand, imp, ty, id, tail),
            ExprKind::Interpolate { parts } => self.interpolate(parts, ty, span),
            ExprKind::Panic { kind, message } => self.panic_expr(*kind, *message, ty, span),
            ExprKind::DynCoerce { value, iface, dict } => {
                self.dyn_coerce(*value, *iface, dict, span)
            }
            ExprKind::CallSite(part) => self.call_site(*part, ty, span),
            ExprKind::Contracted { body, contract } => self.contracted(*body, contract, tail),
            ExprKind::Refined { value, check } => self.refined_expr(*value, check),
            ExprKind::Error => Err(Ice::new(format!(
                "an expression with an error reached MIR lowering at {span:?}"
            ))),
            // THIR's `ExprKind` is `#[non_exhaustive]`: a kind added later
            // is an internal error until it is lowered (D-554).
            _ => Err(Ice::new(format!(
                "a kind of expression MIR does not lower reached it at {span:?}"
            ))),
        }
    }

    /// Lowers `id` (not in tail position) and converts its value to
    /// `repr` (D6).
    pub(super) fn expr_as(&mut self, id: ExprId, repr: Repr) -> Result<Option<Operand>, Ice> {
        let Some(op) = self.expr(id, false)? else {
            return Ok(None);
        };
        let ty = self.ty(id)?;
        self.to_repr(op, self.repr_of(ty), repr, ty).map(Some)
    }

    /// A call, `id`, by what it calls.
    fn call(
        &mut self,
        id: ExprId,
        callee: &ThirCallee,
        args: &[ExprId],
        ty: cheby_iface::Ty,
        span: cheby_diag::Span,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        match callee {
            ThirCallee::Fn { def, dicts, .. } => {
                // `list::fold` over `string::split` takes the parts one
                // at a time (`split_fold.rs`).
                if dicts.is_empty()
                    && self.cx.target == crate::Target::Native
                    && let Some(split) = self.split_fold(*def, args)?
                {
                    return self.call_split_fold(&split, args, ty, tail);
                }
                // Dictionaries first (D-453); they are not expressions, so
                // evaluation order is unchanged (§5.15.1).
                let Some(dict_ops) = self.call_dicts(dicts, span)? else {
                    return Ok(None);
                };
                let sig = abi_sig(self.cx.defs.fn_sig(*def)?, self.cx.defs.globals);
                let want = sig.params.get(dicts.len()..).unwrap_or_default();
                if want.len() != args.len() {
                    return Err(Ice::new(format!(
                        "call of {def:?} with {} arguments for {} parameters",
                        args.len(),
                        want.len()
                    )));
                }
                // Arguments left to right (§5.15.1), each converted to the
                // callee's parameter representation.
                let mut ops = Vec::with_capacity(args.len());
                for (&arg, &repr) in args.iter().zip(want) {
                    let Some(op) = self.expr_as(arg, repr)? else {
                        return Ok(None);
                    };
                    ops.push(op);
                }
                // The callee's `requires` clauses, at the call (D-2331), or
                // those of the function a call-site call names (D-2787),
                // unless they are proved (D-2536).
                match self.call_site_written(id) {
                    _ if self.proves_call(id) => {}
                    Some(written) => {
                        let site = self.call_site_place(args)?;
                        let named = ops
                            .len()
                            .checked_sub(3)
                            .and_then(|n| ops.get(..n))
                            .ok_or_else(|| Ice::new("a call-site call without its three parts"))?;
                        self.check_requires(written, &dict_ops, named, site)?;
                    }
                    None => self.check_requires(*def, &dict_ops, &ops, span)?,
                }
                if self.is_self_jump(callee, tail)? {
                    // A self tail call of a function with `ensures`
                    // clauses (D-2333).
                    return self.self_jump(ops, dict_ops);
                }
                if self.mod_cons_item_call(*def, tail) {
                    // A self call modulo cons, or a self jump in the clone
                    // (D-2248).
                    let mut args = dict_ops;
                    args.extend(ops);
                    return self.mod_cons_call(None, args);
                }
                self.call_fn(*def, dict_ops, ops, ty, tail)
            }
            ThirCallee::Ctor { ctor, ty_args } => {
                self.ctor_call(*ctor, id, ty_args, args, ty, span)
            }
            ThirCallee::Iface { iface_fn, dict } => {
                self.call_iface(*iface_fn, dict, args, ty, span, tail)
            }
            ThirCallee::Dyn { iface_fn } => self.call_dyn(*iface_fn, args, ty, span, tail),
            ThirCallee::Value(callee) => self.call_value(id, *callee, args, ty, span, tail),
            // THIR's `Callee` is `#[non_exhaustive]` (as above).
            _ => Err(Ice::new(format!(
                "a kind of call MIR does not lower reached it at {span:?}"
            ))),
        }
    }

    /// The dictionary objects of a call at `span` (D-453), or `None` if
    /// building one diverged.
    pub(super) fn call_dicts(
        &mut self,
        dicts: &[thir::Dict],
        span: cheby_diag::Span,
    ) -> Result<Option<Vec<Operand>>, Ice> {
        let mut ops = Vec::with_capacity(dicts.len());
        for d in dicts {
            let Some(op) = self.dict(d, span)? else {
                return Ok(None);
            };
            ops.push(op);
        }
        Ok(Some(ops))
    }

    /// A direct call of the top-level function `def` (through its slot,
    /// D-043): `dicts` are its dictionary objects and `args` its
    /// arguments, already lowered and in the callee's parameter
    /// representations. The result, a uniform word (D-453), is converted
    /// to the representation of `ret_ty`. In tail position (`tail`) the
    /// call is the block's tail call and the result is `None` (D-015).
    pub(super) fn call_fn(
        &mut self,
        def: cheby_iface::DefId,
        dicts: Vec<Operand>,
        args: Vec<Operand>,
        ret_ty: cheby_iface::Ty,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        // Every direct call of a THIR callee, an operator's function and an
        // interpolation's `show` included, comes here.
        self.cx.defs.replaced(def)?;
        // A plain std kernel is called at the call site, without its
        // wrapper (`external.rs`).
        if dicts.is_empty()
            && self.cx.target == crate::Target::Native
            && let Some(symbol) = crate::lower::external::direct_kernel(def, &self.cx.defs)?
        {
            return self.call_kernel(def, symbol, args, ret_ty, tail);
        }
        let args = if self.cx.target == crate::Target::Js && dicts.is_empty() {
            match self.call_js_kernel(def, args, ret_ty, tail)? {
                Ok(result) => return Ok(result),
                Err(args) => args,
            }
        } else {
            args
        };
        let mut ops = dicts;
        ops.extend(args);
        let callee = Callee::Direct(def);
        if self.tail_exit(tail) {
            // Every Cheby function returns a uniform word, so the callee's
            // result is ours unchanged (D-453, D-015).
            if self.keeps_caller_frame(def)? {
                // A tail-called wait, handle check or decision point keeps
                // its caller's frame, which gives a deadlock line, the
                // handle panic and a world line their location (D-861,
                // D-856, D-2076, D-2081, D-2083).
                let result =
                    self.define_result(Repr::Value, ret_ty, Rvalue::Call { callee, args: ops })?;
                self.terminate(Terminator::Return(Operand::Local(result)))?;
            } else {
                self.terminate(Terminator::TailCall { callee, args: ops })?;
            }
            return Ok(None);
        }
        let result = self.define_result(Repr::Value, ret_ty, Rvalue::Call { callee, args: ops })?;
        self.from_uniform(Operand::Local(result), ret_ty).map(Some)
    }

    /// Whether a tail call of `def` from this body is compiled as a call
    /// and a return (D-861, D-2076, D-2081, D-2083): the body is outside
    /// package `std` and `def` is one of std's [`crate::waits::FRAME_KEEPING`]
    /// or [`crate::waits::FRAME_KEEPING_EXCEPTIONS`].
    pub(super) fn keeps_caller_frame(&self, def: cheby_iface::DefId) -> Result<bool, Ice> {
        if !self.pending.outside_std()
            || def.module == cheby_iface::ModuleId::BUILTIN
            || self.cx.defs.modules.try_get(def.module)?.package != cheby_iface::PackageId::STD
        {
            return Ok(false);
        }
        let name = self.cx.defs.name(def)?;
        Ok(crate::waits::keeps_frame(&name.module, &name.item))
    }

    /// A block: its statements, then its tail (`Nil` when missing, §5.1).
    fn block(
        &mut self,
        stmts: &[thir::Stmt],
        value: Option<ExprId>,
        span: cheby_diag::Span,
        tail: bool,
    ) -> Result<Option<Operand>, Ice> {
        let outer = self.enter_scope(ScopeStart::At(span), Some(span));
        let mut reached = true;
        for stmt in stmts {
            if self.stmt(stmt, span)?.is_none() {
                reached = false;
                break;
            }
        }
        let value = match value {
            _ if !reached => None,
            Some(e) => self.expr(e, tail)?,
            None => Some(Operand::Const(Const::Nil)),
        };
        self.scope = outer;
        Ok(value)
    }
}
