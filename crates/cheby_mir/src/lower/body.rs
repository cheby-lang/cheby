//! Function bodies: [`BodyCx`], the state of lowering one body, its
//! helpers for every lowering file, and statement dispatch (plan §4.2).
//!
//! Every lowering method is `pub(super)`, takes `&mut self` and returns
//! `Result<_, Ice>`. A method that lowers an expression returns
//! `Option<Operand>`: `None` means the expression diverged (the current
//! block ended in a tail call or a panic), so the rest of the enclosing
//! block is unreachable. Every THIR construct lowers (D-554); a kind
//! added to THIR later is an [`Ice`] until it is lowered.

use std::rc::Rc;

use cheby_diag::{Span, TextRange};
use cheby_iface::{Generics, Ice, Idx, Name, Ty};
use cheby_types::thir::{self, ExprId};

use crate::builder::FunctionBuilder;
use crate::ir::{
    Abi, BlockId, Const, FnKey, Function, Local, Operand, Rvalue, Stmt, StrId, Terminator,
};
use crate::lower::closure::{LocalContracts, local_contracts};
use crate::lower::contract::{Ensures, Frame, ParamBinding};
use crate::lower::modcons::{self, ModCons, Target};
use crate::lower::{LowerCx, Pending};
use crate::positions::{Pos, VarScope};
use crate::repr::{Repr, repr_of};

/// Lowers a function, constant or test body into a Cheby-ABI function.
/// `dicts` uniform parameters come first (one per bound, D-453), then
/// the body's parameters. Closures and other functions the body needs go
/// to `pending`.
pub(super) fn lower_body(
    key: FnKey,
    span: Span,
    body: &thir::Body,
    dicts: usize,
    cx: &LowerCx<'_>,
    pending: &mut Pending,
) -> Result<Function, Ice> {
    let generics = match key {
        FnKey::Item(def) => Some(&cx.defs.fn_sig(def)?.generics),
        FnKey::ValueShim(_)
        | FnKey::Closure { .. }
        | FnKey::ConstInit(_)
        | FnKey::Test(_)
        | FnKey::Entry(_)
        | FnKey::Trampoline(_)
        | FnKey::TupleDictFn { .. }
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. }
        | FnKey::Continuation { .. }
        | FnKey::ModCons { .. }
        | FnKey::Specialized { .. } => None,
    };
    // A top-level function with calls modulo cons gets a clone that
    // continues them (§5.15.4, D-2248).
    let mc = match key {
        FnKey::Item(def) => modcons::scan(body, body.value, Target::Item(def), &|expr| {
            builds_checked(cx, expr)
        })?
        .map(|sites| {
            ModCons::new(
                sites,
                Target::Item(def),
                FnKey::ModCons {
                    owner: def,
                    closure: None,
                },
            )
        }),
        FnKey::ValueShim(_)
        | FnKey::Closure { .. }
        | FnKey::ConstInit(_)
        | FnKey::Test(_)
        | FnKey::Entry(_)
        | FnKey::Trampoline(_)
        | FnKey::TupleDictFn { .. }
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. }
        | FnKey::Continuation { .. }
        | FnKey::Specialized { .. }
        | FnKey::ModCons { .. } => None,
    };
    let contracts = Rc::new(local_contracts(body));
    let b = new_builder(key, span, cx, pending)?;
    let mut lx = BodyCx {
        cx,
        body,
        generics,
        b,
        locals: vec![None; body.locals.len()],
        pending,
        dict_params: Vec::new(),
        site: None,
        mc,
        scope: VarScope::WHOLE,
        frame: Frame::default(),
        ensures: None,
        contracts: Rc::clone(&contracts),
    };
    lx.run(dicts)?;
    let function = lx.b.finish()?;
    if let Some(mc) = lx.mc.take() {
        let clone_key = mc.key();
        let mut b = new_builder(clone_key, span, cx, lx.pending)?;
        // The clone lowers the same expressions again: the report keeps
        // the function's sites only, once each (D-852).
        b.set_record_sites(false);
        let mut clone = BodyCx {
            cx,
            body,
            generics,
            b,
            locals: vec![None; body.locals.len()],
            pending: &mut *lx.pending,
            dict_params: Vec::new(),
            site: None,
            mc: Some(mc.into_clone()),
            scope: VarScope::WHOLE,
            frame: Frame::default(),
            ensures: None,
            contracts,
        };
        clone.add_clone_params()?;
        clone.run(dicts)?;
        let code = clone.b.finish()?;
        lx.pending.add_function(code);
    }
    Ok(function)
}

/// The `@external` whose foreign call a checked body makes.
#[derive(Clone, Copy, Debug)]
pub(super) enum Foreign<'a> {
    Native(&'a thir::External),
    Js(&'a thir::JsExternal),
}

/// The function of `f`, whose `@external` `foreign` replaces its body on
/// this target and whose arguments are wrapped or whose result is checked
/// (D-2769, D-2772, D-2899): the wrapping of the function values that the
/// foreign code takes, the foreign call that the wrapper makes, then the
/// checks of the result against the
/// refined aliases of the return type and the `ensures` clauses in
/// `checks`, as a function with a body checks its own, then the return.
/// It has the function's key, so a direct call, a function value and a
/// call from another package all check the result.
pub(super) fn lower_checked_external(
    f: &thir::FnDef,
    checks: &thir::Body,
    foreign: Foreign<'_>,
    cx: &LowerCx<'_>,
    pending: &mut Pending,
) -> Result<Function, Ice> {
    let generics = Some(&cx.defs.fn_sig(f.def)?.generics);
    let b = new_builder(FnKey::Item(f.def), f.span, cx, pending)?;
    let mut lx = BodyCx {
        cx,
        body: checks,
        generics,
        b,
        locals: vec![None; checks.locals.len()],
        pending,
        dict_params: Vec::new(),
        site: None,
        mc: None,
        scope: VarScope::WHOLE,
        frame: Frame::default(),
        ensures: None,
        contracts: Rc::new(local_contracts(checks)),
    };
    lx.run_checked_external(f, foreign)?;
    lx.b.finish()
}

/// A builder for a Cheby function with key `key` whose source is `span`,
/// recording what the unit records.
pub(super) fn new_builder(
    key: FnKey,
    span: Span,
    cx: &LowerCx<'_>,
    pending: &Pending,
) -> Result<FunctionBuilder, Ice> {
    let mut b = FunctionBuilder::new(key, Abi::Cheby, Repr::Value, span)?;
    b.set_entry_loc(&cx.location(span)?)?;
    b.set_record_sites(pending.records_sites());
    b.set_record_call_locs(pending.records_call_locs());
    // D-938: the entry takes the name's position (D-1170).
    if pending.records_positions() {
        b.set_record_positions();
        if let Some(pos) = pending.position(cx, span) {
            b.set_entry_position(pos)?;
        }
    }
    Ok(b)
}

/// Where a scope starts ([`BodyCx::enter_scope`]).
#[derive(Clone, Copy, Debug)]
pub(super) enum ScopeStart {
    /// After this span: a `let`'s value.
    After(Span),
    /// With this span: an arm's first pattern, a block or a local function.
    At(Span),
}

/// The state of lowering one body.
pub(super) struct BodyCx<'a, 'cx> {
    pub(super) cx: &'a LowerCx<'cx>,
    pub(super) body: &'a thir::Body,
    /// The enclosing item's type parameters, to name types in internal
    /// errors.
    pub(super) generics: Option<&'cx Generics>,
    pub(super) b: FunctionBuilder,
    /// The MIR local of each THIR local, by the resolver's id.
    pub(super) locals: Vec<Option<Local>>,
    /// What the unit needs besides this body's function.
    pub(super) pending: &'a mut Pending,
    /// The local holding each dictionary of the enclosing item's bounds,
    /// in (type parameter, bound) order (D-453): the item's leading
    /// parameters in its own body, the closure's captures in a closure
    /// that uses them, `None` for one a closure does not capture.
    pub(super) dict_params: Vec<Option<Local>>,
    /// The span of the innermost expression being lowered
    /// ([`BodyCx::expr`]): the site [`BodyCx::define`] records for an
    /// allocation or a call when the builder records sites (D-717).
    pub(super) site: Option<Span>,
    /// The state of lowering a function with calls modulo cons, or its
    /// clone (D-2248); `None` for every other body.
    pub(super) mc: Option<ModCons<'a>>,
    /// Where a name bound now is in scope (D-3227): all of the function
    /// outside of a block and an arm.
    pub(super) scope: VarScope,
    /// The function this body belongs to, for its `ensures` clauses.
    pub(super) frame: Frame<'a>,
    /// The `ensures` clauses of the body, once its contract is met
    /// (D-2622).
    pub(super) ensures: Option<Ensures<'a>>,
    /// The local functions of [`Self::body`] with a contract, shared by the
    /// closures in it.
    pub(super) contracts: Rc<LocalContracts<'a>>,
}

/// Whether values of `ty` are built with a check, of an invariant or of
/// the refined aliases of the fields: a container of a call modulo cons of
/// such a type built in place is checked once the value is complete
/// (D-2717, D-2719).
fn has_invariant(cx: &LowerCx<'_>, ty: Ty) -> bool {
    let cheby_iface::TyKind::Named { def, .. } = cx.defs.globals.types.kind(ty) else {
        return false;
    };
    type_checked(cx, *def)
}

/// Whether the construction `expr` is checked: of a type whose values are,
/// or a record update that copies one inside the value (D-2894).
pub(super) fn builds_checked(cx: &LowerCx<'_>, expr: &thir::Expr) -> bool {
    has_invariant(cx, expr.ty)
        || matches!(
            &expr.kind,
            thir::ExprKind::RecordUpdate { fields, .. }
                if fields.iter().any(|f| copies_checked(cx, f.steps().skip(1)))
        )
}

/// Whether one of the values that `steps` read a field of is of a type
/// whose values are built with a check.
pub(super) fn copies_checked<'s>(
    cx: &LowerCx<'_>,
    mut steps: impl Iterator<Item = &'s [(cheby_iface::DefId, u32)]>,
) -> bool {
    steps.any(|step| {
        step.first().is_some_and(|&(ctor, _)| {
            crate::layout::ctor_layout(ctor, &cx.defs)
                .is_ok_and(|desc| type_checked(cx, desc.type_def))
        })
    })
}

/// Whether values of the type `def` are built with a check.
fn type_checked(cx: &LowerCx<'_>, def: cheby_iface::DefId) -> bool {
    def.module != cheby_iface::ModuleId::BUILTIN
        && matches!(
            cx.defs.item(def).map(|item| &item.sig),
            Ok(cheby_iface::ItemSig::Type(t)) if t.check.is_some()
        )
}

impl<'a> BodyCx<'a, '_> {
    fn run(&mut self, dicts: usize) -> Result<(), Ice> {
        for _ in 0..dicts {
            let local = self.b.add_param(Repr::Value, None, None)?;
            self.dict_params.push(Some(local));
        }
        let body = self.body;
        for &p in &body.params {
            let decl = body
                .local(p)
                .ok_or_else(|| Ice::new("a parameter without its local"))?;
            let repr = self.repr_of(decl.ty);
            let local = self.b.add_param(repr, Some(decl.name), Some(decl.ty))?;
            self.record_var(local, decl.name, decl.ty, VarScope::WHOLE);
            self.bind(p, local)?;
            self.frame.params.push(ParamBinding::Local(p, local));
        }
        if self.is_check_body()? {
            return self.run_check(body.value);
        }
        if let Some(target) = self.checked_target()? {
            return self.run_checked(target, body.value);
        }
        if let FnKey::Item(def) = self.b.key() {
            self.frame.target = Some(Target::Item(def));
        }
        let value = self.expr(body.value, true)?;
        if let Some(value) = value {
            self.return_value(value, body.value)?;
        }
        Ok(())
    }

    /// [`lower_checked_external`]'s body: the parameters, the wrapping of
    /// the function values among them, the foreign call, the checks of its
    /// result and its return.
    fn run_checked_external(&mut self, f: &thir::FnDef, foreign: Foreign<'_>) -> Result<(), Ice> {
        let body = self.body;
        for &p in &body.params {
            let decl = body
                .local(p)
                .ok_or_else(|| Ice::new("a parameter without its local"))?;
            let repr = self.repr_of(decl.ty);
            let local = self.b.add_param(repr, Some(decl.name), Some(decl.ty))?;
            self.record_var(local, decl.name, decl.ty, VarScope::WHOLE);
            self.bind(p, local)?;
            self.frame.params.push(ParamBinding::Local(p, local));
        }
        let thir::ExprKind::Contracted { contract, .. } = &self.expr_data(body.value)?.kind else {
            return Err(Ice::new(
                "an external function's checks without their clauses",
            ));
        };
        // The foreign code gets the wrappers: what it calls checks its
        // arguments (D-2899).
        self.wrap_params(contract, None)?;
        let mut args = Vec::with_capacity(body.params.len());
        for &p in &body.params {
            let arg = self.lookup(p)?;
            args.push(self.base_local(arg)?);
        }
        let sig = self.cx.defs.fn_sig(f.def)?;
        let result = match foreign {
            Foreign::Native(ext) => {
                crate::lower::external::foreign_call(&mut self.b, f, ext, sig, self.cx, &args)?
            }
            Foreign::Js(ext) => {
                crate::lower::js::foreign_call(&mut self.b, f, ext, sig, self.cx, &args)?
            }
        };
        self.ensures = Some(Ensures {
            clauses: &contract.ensures,
            ret: contract.ret.as_ref(),
            header: None,
            header_dicts: false,
            params: self.frame.params.clone(),
            dicts: self.dict_params.clone(),
        });
        let result = self.wrap_return(result)?;
        self.check_ensures_word(&result)?;
        self.terminate(Terminator::Return(result))
    }

    /// Returns `value`, the value of the body expression `body`, as a
    /// uniform word (D-453), at the position of the body's innermost tail
    /// (D-938).
    pub(super) fn return_value(&mut self, value: Operand, body: ExprId) -> Result<(), Ice> {
        let outer = self.enter_position(self.tail_span(body)?)?;
        let ty = self.ty(body)?;
        let value = self.to_uniform(value, ty)?;
        // The clone of a function with calls modulo cons fills its hole
        // and returns the value built so far (D-2248), which it checks
        // against the `ensures` clauses (D-2625).
        if !self.clone_return(value.clone())? {
            let value = self.wrap_return(value)?;
            self.check_ensures_word(&value)?;
            self.terminate(Terminator::Return(value))?;
        }
        self.leave_position(outer)
    }

    /// Binds THIR local `id` to MIR local `local`.
    pub(super) fn bind<I: Idx>(&mut self, id: I, local: Local) -> Result<(), Ice> {
        let slot = self
            .locals
            .get_mut(id.index())
            .ok_or_else(|| Ice::new("a THIR local outside the body's table"))?;
        *slot = Some(local);
        Ok(())
    }

    /// The value of local `id`.
    pub(super) fn lookup<I: Idx>(&self, id: I) -> Result<Operand, Ice> {
        self.locals
            .get(id.index())
            .copied()
            .flatten()
            .map(Operand::Local)
            .ok_or_else(|| Ice::new(format!("THIR local {id:?} used before its binding")))
    }

    /// The THIR expression `id`.
    pub(super) fn expr_data(&self, id: ExprId) -> Result<&'a thir::Expr, Ice> {
        let body: &'a thir::Body = self.body;
        body.expr(id)
            .ok_or_else(|| Ice::new(format!("no THIR expression {id:?}")))
    }

    /// The type of expression `id`.
    pub(super) fn ty(&self, id: ExprId) -> Result<Ty, Ice> {
        Ok(self.expr_data(id)?.ty)
    }

    /// The representation of values of the closed type `ty`.
    pub(super) fn repr_of(&self, ty: Ty) -> Repr {
        repr_of(ty, self.cx.defs.globals)
    }

    /// `ty` as users write it (D-463).
    pub(super) fn show(&self, ty: Ty) -> String {
        self.cx.show(ty, self.generics)
    }

    /// Defines a new local of `repr` as `value` in the current block.
    /// The local an `alloc` or a call defines gets the current expression's
    /// span as its site, which the builder keeps only when it records sites
    /// for `--reuse-report` (D-717, D-852). A call's site is also its
    /// location (D-856), which the builder keeps in units outside `std`.
    pub(super) fn define(&mut self, repr: Repr, value: Rvalue) -> Result<Local, Ice> {
        let is_call = matches!(value, Rvalue::Call { .. });
        let site = self
            .site
            .filter(|_| is_call || matches!(value, Rvalue::Alloc { .. }));
        let local = self.b.assign(repr, value)?;
        if let Some(site) = site {
            self.b.record_site(local, site);
            if is_call && self.b.records_call_locs() {
                let location = self.cx.location(site)?;
                self.b.record_call_loc(local, &location)?;
            }
        }
        Ok(local)
    }

    /// [`BodyCx::define`] of the result of a call that gives a value of the
    /// type `ty`. On `js` the local keeps the type, which tells the JS
    /// emitter whether the value can hold a handle.
    pub(super) fn define_result(
        &mut self,
        repr: Repr,
        ty: Ty,
        value: Rvalue,
    ) -> Result<Local, Ice> {
        let local = self.define(repr, value)?;
        self.keep_type(local, ty)?;
        Ok(local)
    }

    /// Keeps `ty` as the type of `local` on `js` ([`BodyCx::define_result`]).
    pub(super) fn keep_type(&mut self, local: Local, ty: Ty) -> Result<(), Ice> {
        if self.cx.target == crate::Target::Js {
            self.b.set_type(local, ty)?;
        }
        Ok(())
    }

    /// Makes the start of `span` the position of what follows (D-938,
    /// D-1170) and returns the position it replaces, for
    /// [`BodyCx::leave_position`]. A span outside the unit's file, or a
    /// unit without positions, keeps the current one.
    pub(super) fn enter_position(&mut self, span: Span) -> Result<Option<Pos>, Ice> {
        match self.pending.position(self.cx, span) {
            Some(pos) => self.b.set_position(pos),
            None => Ok(self.b.position()),
        }
    }

    /// Makes `previous`, which [`BodyCx::enter_position`] returned, the
    /// position of what follows again.
    pub(super) fn leave_position(&mut self, previous: Option<Pos>) -> Result<(), Ice> {
        self.b.restore_position(previous)
    }

    /// Makes `from` the start of the scope of the names bound next and the
    /// end of `around`, a block or an arm, its end, and returns the scope to
    /// put back (D-3227). Without `around`, and for a span outside the
    /// unit's file, that side stays as it is.
    pub(super) fn enter_scope(&mut self, from: ScopeStart, around: Option<Span>) -> VarScope {
        let from = match from {
            ScopeStart::After(span) => self.end_position(span),
            ScopeStart::At(span) => self.pending.position(self.cx, span),
        };
        let to = around.and_then(|span| self.end_position(span));
        let scope = VarScope {
            from: from.unwrap_or(self.scope.from),
            to: to.unwrap_or(self.scope.to),
        };
        std::mem::replace(&mut self.scope, scope)
    }

    /// The position right after `span`, as [`Pending::position`] gives the
    /// one of its start.
    fn end_position(&self, span: Span) -> Option<Pos> {
        let end = span.range.end();
        let end = Span::new(span.file, TextRange::empty(end));
        self.pending.position(self.cx, end)
    }

    /// Appends a statement to the current block.
    pub(super) fn emit(&mut self, stmt: Stmt) -> Result<(), Ice> {
        self.b.push(stmt)
    }

    /// Ends the current block.
    pub(super) fn terminate(&mut self, term: Terminator) -> Result<(), Ice> {
        self.b.terminate(term)
    }

    /// A static `String` constant holding `text`.
    pub(super) fn string_const(&mut self, text: &str) -> Result<Operand, Ice> {
        Ok(Operand::Const(Const::Str(self.b.string(text)?)))
    }

    /// The string-table id of `path:line:col` of the start of `span`
    /// (D-421, D-449), for [`Rvalue::Checked`] and [`Terminator::Panic`].
    pub(super) fn location_id(&mut self, span: Span) -> Result<StrId, Ice> {
        let text = self.cx.location(span)?;
        self.b.string(&text)
    }

    /// Binds a name to `op`, a value of type `ty` (already in `ty`'s
    /// representation). A fresh temporary takes the name; anything else
    /// (a constant, another binding) is moved into a new local, so every
    /// binding is its own local.
    pub(super) fn bind_name<I: Idx>(
        &mut self,
        id: I,
        name: Name,
        ty: Ty,
        op: Operand,
    ) -> Result<(), Ice> {
        let repr = self.repr_of(ty);
        let local = match op {
            Operand::Local(l) if self.b.name_local(l, name, ty)? => l,
            op @ (Operand::Local(_) | Operand::Const(_)) => {
                let l = self.b.new_local(repr, Some(name), Some(ty))?;
                self.emit(Stmt::Assign {
                    dst: l,
                    value: Rvalue::Use(op),
                })?;
                l
            }
        };
        self.record_var(local, name, ty, self.scope);
        self.bind(id, local)
    }

    /// Records that `local` holds the binding `name` of type `ty`, a
    /// variable of full debug info (D-2646), when the function keeps
    /// positions.
    fn record_var(&mut self, local: Local, name: Name, ty: Ty, scope: VarScope) {
        if self.b.records_positions() {
            let text = self.cx.defs.globals.names.get(name);
            let shown = self.show(ty);
            self.b.record_var(local, text, shown, scope);
        }
    }

    /// Lowers one statement of a block whose span is `block_span`.
    /// `None` means the statement diverged.
    pub(super) fn stmt(&mut self, stmt: &thir::Stmt, block_span: Span) -> Result<Option<()>, Ice> {
        match stmt {
            thir::Stmt::Let { pat, init } => self.let_stmt(pat, *init),
            thir::Stmt::Expr(e) => {
                // The value is unused; the RC pass drops it.
                Ok(self.expr(*e, false)?.map(|_| ()))
            }
            thir::Stmt::Assert { cond, message } => self.assert_stmt(*cond, *message),
            thir::Stmt::LetAssert { pat, init, message } => self.let_assert(pat, *init, *message),
            // THIR's `Stmt` is `#[non_exhaustive]`: a kind added later is
            // an internal error until it is lowered (D-554).
            _ => Err(Ice::new(format!(
                "a kind of statement MIR does not lower reached it in the block at {block_span:?}"
            ))),
        }
    }
}

/// Helpers for the owners of plan §4.2 that today's lowering does not
/// use yet.
#[expect(
    dead_code,
    reason = "helpers of plan §4.2 for wave 2's lowering files; the wave-2 IR steward removes this once all are used"
)]
impl BodyCx<'_, '_> {
    /// A new empty block. The current block does not change.
    pub(super) fn new_block(&mut self) -> Result<BlockId, Ice> {
        self.b.new_block()
    }

    /// A new parameter of `block`.
    pub(super) fn block_param(&mut self, block: BlockId, repr: Repr) -> Result<Local, Ice> {
        self.b.add_block_param(block, repr)
    }

    /// Makes `block` the current block.
    pub(super) fn switch_to(&mut self, block: BlockId) -> Result<(), Ice> {
        self.b.switch_to(block)
    }

    /// Whether the current block has ended.
    pub(super) fn is_terminated(&self) -> bool {
        self.b.is_terminated()
    }

    /// Defines the existing local `dst` as `value`.
    pub(super) fn assign(&mut self, dst: Local, value: Rvalue) -> Result<(), Ice> {
        self.emit(Stmt::Assign { dst, value })
    }

    /// Ends the current block with a jump to `block`, passing `args`.
    pub(super) fn goto(&mut self, block: BlockId, args: Vec<Operand>) -> Result<(), Ice> {
        self.terminate(Terminator::Goto {
            target: block,
            args,
        })
    }

    /// The `path:line:col` of the start of `span` as a static `String`
    /// (D-449).
    pub(super) fn location(&mut self, span: Span) -> Result<Operand, Ice> {
        let id = self.location_id(span)?;
        Ok(Operand::Const(Const::Str(id)))
    }

    /// The source text of `span`, as written (for `assert` messages,
    /// D-096).
    pub(super) fn source_text(&self, span: Span) -> Result<String, Ice> {
        self.cx
            .sources
            .file(span.file)
            .and_then(|f| span.range.slice(f.text()))
            .map(str::to_owned)
            .ok_or_else(|| Ice::new(format!("no source text for span {span:?}")))
    }

    /// The unit's pending functions, shims, statics and trampolines.
    pub(super) fn pending(&mut self) -> &mut Pending {
        self.pending
    }

    /// The span of the value a body returns: the innermost tail of its
    /// blocks.
    pub(super) fn tail_span(&self, mut id: ExprId) -> Result<Span, Ice> {
        loop {
            let e = self.expr_data(id)?;
            match &e.kind {
                thir::ExprKind::Block { tail: Some(t), .. } => id = *t,
                thir::ExprKind::Lit(_)
                | thir::ExprKind::Local(_)
                | thir::ExprKind::Ctor { .. }
                | thir::ExprKind::Call { .. }
                | thir::ExprKind::Block { .. }
                | thir::ExprKind::FnRef { .. }
                | thir::ExprKind::ConstRef { .. }
                | thir::ExprKind::Closure { .. }
                | thir::ExprKind::LocalFn { .. }
                | thir::ExprKind::SelfRef { .. }
                | thir::ExprKind::Case { .. }
                | thir::ExprKind::Field { .. }
                | thir::ExprKind::Record { .. }
                | thir::ExprKind::RecordUpdate { .. }
                | thir::ExprKind::Tuple(_)
                | thir::ExprKind::List { .. }
                | thir::ExprKind::Binary { .. }
                | thir::ExprKind::Not(_)
                | thir::ExprKind::Neg { .. }
                | thir::ExprKind::Interpolate { .. }
                | thir::ExprKind::Panic { .. }
                | thir::ExprKind::DynCoerce { .. }
                | thir::ExprKind::CallSite(_)
                | thir::ExprKind::Error
                | _ => return Ok(e.span),
            }
        }
    }
}
