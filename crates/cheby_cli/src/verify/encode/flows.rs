//! Which arguments a function value accepts, followed through the values
//! that carry it (D-2546, D-2888).
//!
//! A function value that crossed a written function type with a refined alias
//! among its parameter types checks its arguments at run time, whatever the
//! code that calls it can see. The type of the value does not say so, since a
//! refined alias is gone from a [`Ty`]. So the encoder keeps a [`Flow`] for
//! each local that may hold a function value: the shape it was written with,
//! read back from the constructor's field, the list's element or the call's
//! result that the value comes from.
//!
//! - A call through a value whose flow is known proves its arguments.
//! - A call through a value whose flow is not known is not proved, when some
//!   refined alias could stand in its type.
//! - A value that crosses into a place written with other refined aliases, or
//!   with none, proves that the place's arguments meet the value's own.
//! - What goes into a handle, such as a channel, comes out at another place that
//!   knows only the handle's type, and a value of that type is not wrapped. So a
//!   function value in a handle accepts every argument of its type, which is
//!   proved where it goes in and known where it comes out (D-3093).

use super::{
    BinOpKind, Body, Callee, DefId, Encoder, ExprId, ExprKind, Frame, FxHashMap, ItemSig, Kind,
    ListItem, LocalId, Pat, PatKind, Program, Refine, Span, Ty, TyKind, Unsupported, implies,
    subst, type_args,
};

/// What is known of the function values inside a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    /// The refined aliases of the parameters of the function values in it,
    /// `None` when they accept every argument of their types.
    Known(Option<Refine>),
    /// Some function value in it may check its arguments, and the prover
    /// does not know which aliases.
    Unknown,
}

impl Flow {
    /// The flow of a value that is one of two.
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Known(a), Self::Known(b)) if a == b => Self::Known(a),
            // A function value that accepts everything also accepts what the
            // other does.
            (Self::Known(Some(one)), Self::Known(None))
            | (Self::Known(None), Self::Known(Some(one)))
                if !one.takes_functions() =>
            {
                Self::Known(Some(one))
            }
            (Self::Known(_), Self::Known(_)) | (Self::Unknown, _) | (_, Self::Unknown) => {
                Self::Unknown
            }
        }
    }

    /// The flow of a part of the value: what `part` finds in its shape.
    fn part(&self, part: impl FnOnce(&Refine) -> Option<Refine>) -> Self {
        match self {
            Self::Known(shape) => Self::Known(shape.as_ref().and_then(part)),
            Self::Unknown => Self::Unknown,
        }
    }
}

/// The function values that a construction or a call passes on, with the
/// types written where they go.
pub(super) struct Crossing<'a> {
    /// The declared types, with the callee's type parameters.
    pub(super) declared: &'a [Ty],
    /// The refined aliases written in them.
    pub(super) shapes: &'a [Option<Refine>],
    pub(super) ty_args: &'a [Ty],
    /// The function that is called, or the type that is built.
    pub(super) to: Option<DefId>,
}

impl<'p> Encoder<'p> {
    /// Whether a value of `ty` can hold a function value one of whose
    /// parameters is of a type that some refined alias of the program names:
    /// nothing else can have a wrapper that checks (D-2525).
    pub(super) fn may_refine(&self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        if self.facts_of.refined.is_empty() || seen.contains(&ty) {
            return false;
        }
        let program = self.program;
        match program.kind(ty) {
            TyKind::Fn { params, ret } => {
                params.iter().any(|&p| self.refinable(p, &mut Vec::new()))
                    || self.may_refine(*ret, seen)
            }
            TyKind::Tuple(elems) => elems.iter().any(|&e| self.may_refine(e, seen)),
            TyKind::Named { def, args } => {
                seen.push(ty);
                args.iter().any(|&a| self.may_refine(a, seen))
                    || program
                        .inside(*def, args)
                        .into_iter()
                        .any(|t| self.may_refine(t, seen))
            }
            TyKind::Error | TyKind::Never | TyKind::Param(_) | TyKind::Dyn { .. } => false,
        }
    }

    /// Whether a function of the type `ty` can get function values that check
    /// their arguments.
    pub(super) fn passes_functions(&self, ty: Ty) -> bool {
        match self.program.kind(ty) {
            TyKind::Fn { params, .. } => {
                params.iter().any(|&p| self.may_refine(p, &mut Vec::new()))
            }
            TyKind::Named { .. }
            | TyKind::Tuple(_)
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Never
            | TyKind::Error => false,
        }
    }

    /// Whether a refined alias can stand in a written type that is `ty`.
    fn refinable(&self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        if seen.contains(&ty) {
            return false;
        }
        seen.push(ty);
        let program = self.program;
        if self
            .facts_of
            .refined
            .iter()
            .any(|&target| stands_for(program, target, ty))
        {
            return true;
        }
        match program.kind(ty) {
            TyKind::Named { args, .. } => args.iter().any(|&a| self.refinable(a, seen)),
            TyKind::Tuple(elems) => elems.iter().any(|&e| self.refinable(e, seen)),
            TyKind::Fn { params, .. } => params.iter().any(|&p| self.refinable(p, seen)),
            TyKind::Error | TyKind::Never | TyKind::Param(_) | TyKind::Dyn { .. } => false,
        }
    }

    /// The flow of a value of `ty` that nothing is known of.
    fn unknown_flow(&self, ty: Ty) -> Flow {
        if self.may_refine(ty, &mut Vec::new()) {
            Flow::Unknown
        } else {
            Flow::Known(None)
        }
    }

    /// The flow of the expression `id`, which the encoder evaluated.
    #[expect(clippy::too_many_lines, reason = "one arm per kind of expression")]
    pub(super) fn flow(&self, frame: &Frame<'p>, id: ExprId) -> Flow {
        let Some(expr) = frame.body.expr(id) else {
            return Flow::Unknown;
        };
        let ty = subst(self.program, expr.ty, &frame.subst);
        if self.def_depth > 0 || !self.may_refine(ty, &mut Vec::new()) {
            return Flow::Known(None);
        }
        match &expr.kind {
            ExprKind::Local(local) | ExprKind::SelfRef { local } => {
                if let Some(local_fn) = frame.local_fns.get(local) {
                    // One with refined parameters is no value (D-2553).
                    let shapes = local_fn.contract.map_or_else(Vec::new, |contract| {
                        contract
                            .params
                            .iter()
                            .map(|p| p.as_ref().and_then(|r| r.shape.wrap_part()))
                            .collect()
                    });
                    return Flow::Known(Refine::fun(shapes));
                }
                frame.flows.get(local).cloned().unwrap_or(Flow::Unknown)
            }
            ExprKind::FnRef { def, .. } => {
                let shapes =
                    self.program
                        .requires_of(*def)
                        .map_or_else(Vec::new, |(_, contract)| {
                            contract
                                .params
                                .iter()
                                .map(|p| p.as_ref().map(|r| r.shape.clone()))
                                .collect()
                        });
                Flow::Known(Refine::fun(shapes))
            }
            // The checks of a closure's own parameters are proved where it is
            // written, for every argument it can get there.
            ExprKind::Closure { params, .. } => Flow::Known(Refine::fun(
                params
                    .iter()
                    .map(|p| p.refine.as_ref().and_then(|r| r.shape.wrap_part()))
                    .collect(),
            )),
            // The value crossed the written type, which proved that it takes
            // what the type allows.
            ExprKind::Refined { check, .. } if check.shape.wraps_functions() => {
                Flow::Known(Some(check.shape.clone()))
            }
            ExprKind::Refined { value, .. } => self.flow(frame, *value),
            ExprKind::Contracted { body, .. } => self.flow(frame, *body),
            ExprKind::Block { tail, .. } => {
                tail.map_or(Flow::Known(None), |tail| self.flow(frame, tail))
            }
            ExprKind::Case { arms, .. } => self.join_all(frame, arms.iter().map(|a| a.body)),
            ExprKind::Tuple(elems) => {
                let mut shapes = Vec::new();
                for &elem in elems {
                    let Flow::Known(shape) = self.flow(frame, elem) else {
                        return Flow::Unknown;
                    };
                    shapes.push(shape);
                }
                Flow::Known(Refine::tuple(shapes))
            }
            ExprKind::List { items } => items
                .iter()
                .map(|item| match item {
                    ListItem::Elem(e) => match self.flow(frame, *e) {
                        Flow::Known(shape) => Flow::Known(Refine::list(shape)),
                        Flow::Unknown => Flow::Unknown,
                    },
                    ListItem::Spread(e) => self.flow(frame, *e),
                })
                .reduce(Flow::join)
                .unwrap_or(Flow::Known(None)),
            ExprKind::Field {
                base,
                index_per_ctor,
                ..
            } => {
                let base_flow = self.flow(frame, *base);
                index_per_ctor
                    .iter()
                    .map(|&(ctor, index)| self.field_flow(ctor, index, &base_flow, ty))
                    .reduce(Flow::join)
                    .unwrap_or(Flow::Unknown)
            }
            ExprKind::Record { ctor, fields, .. } => {
                let mut sorted = fields.to_vec();
                sorted.sort_by_key(|&(index, _)| index);
                let args: Vec<ExprId> = sorted.into_iter().map(|(_, e)| e).collect();
                self.built(frame, *ctor, &args, ty)
            }
            ExprKind::RecordUpdate { base, .. } => {
                // An update may change the type's arguments, and then the
                // new fields say what they hold.
                if type_args(self.program, ty).is_empty() {
                    Flow::Known(None)
                } else {
                    let base_ty = frame.body.expr(*base).map_or(Ty::ERROR, |e| e.ty);
                    if self.unknown_flow(base_ty) == Flow::Known(None) {
                        self.unknown_flow(ty)
                    } else {
                        self.updated(frame, id, self.flow(frame, *base))
                    }
                }
            }
            ExprKind::Call { callee, args } => match callee {
                Callee::Ctor { ctor, .. } => self.built(frame, *ctor, args, ty),
                Callee::Fn { def, ty_args, .. } => {
                    let ty_args: Vec<Ty> = ty_args
                        .iter()
                        .map(|&t| subst(self.program, t, &frame.subst))
                        .collect();
                    let Some(sig) = self.program.fn_sig(*def) else {
                        return Flow::Unknown;
                    };
                    let declared: Vec<Ty> = sig.params.iter().map(|p| p.ty).collect();
                    let flows: Vec<Flow> = args.iter().map(|&a| self.flow(frame, a)).collect();
                    let mut params = self.solve(&declared, &flows, &ty_args);
                    self.settle_held(Some(*def), &ty_args, &mut params);
                    let ret = self
                        .program
                        .ensures_of(*def)
                        .and_then(|(_, contract)| contract.ret.as_ref())
                        .map(|r| &r.shape);
                    self.written(sig.ret, ret, &params)
                }
                Callee::Value(target) => {
                    let local_fn = match frame.body.expr(*target).map(|e| &e.kind) {
                        Some(ExprKind::Local(l) | ExprKind::SelfRef { local: l }) => {
                            frame.local_fns.get(l)
                        }
                        _ => None,
                    };
                    // A local function's result was checked against its
                    // written type; that of another value has no shape.
                    match local_fn {
                        Some(local_fn) => Flow::Known(
                            local_fn
                                .contract
                                .and_then(|c| c.ret.as_ref())
                                .map(|r| r.shape.clone()),
                        ),
                        None => Flow::Unknown,
                    }
                }
                Callee::Iface { .. } | Callee::Dyn { .. } | _ => Flow::Unknown,
            },
            // A constant holds no function value (D-2820), and a `dyn` value
            // is not called.
            ExprKind::Lit(_)
            | ExprKind::ConstRef { .. }
            | ExprKind::Ctor { .. }
            | ExprKind::DynCoerce { .. }
            | ExprKind::Panic { .. }
            | ExprKind::Not(_)
            | ExprKind::Neg { .. }
            | ExprKind::Interpolate { .. }
            | ExprKind::LocalFn { .. } => Flow::Known(None),
            ExprKind::Binary { op, .. } => {
                if matches!(op, BinOpKind::And | BinOpKind::Or) {
                    Flow::Known(None)
                } else {
                    Flow::Unknown
                }
            }
            ExprKind::CallSite(_) | ExprKind::Error | _ => Flow::Unknown,
        }
    }

    fn join_all(&self, frame: &Frame<'p>, ids: impl Iterator<Item = ExprId>) -> Flow {
        ids.filter(|&id| frame.body.expr(id).is_none_or(|e| e.ty != Ty::NEVER))
            .map(|id| self.flow(frame, id))
            .reduce(Flow::join)
            .unwrap_or(Flow::Known(None))
    }

    /// The flow of the update `id` of a value with the flow `base`: the
    /// base's, when each new field holds what the base's field did.
    fn updated(&self, frame: &Frame<'p>, id: ExprId, base: Flow) -> Flow {
        let Some(ExprKind::RecordUpdate { fields, .. }) = frame.body.expr(id).map(|e| &e.kind)
        else {
            return Flow::Unknown;
        };
        for field in fields {
            let Some(value) = frame.body.expr(field.value) else {
                return Flow::Unknown;
            };
            if !self.may_refine(subst(self.program, value.ty, &frame.subst), &mut Vec::new()) {
                continue;
            }
            let new = self.flow(frame, field.value);
            let same = field.inner.is_empty()
                && field
                    .index_per_ctor
                    .iter()
                    .all(|&(ctor, index)| self.field_flow(ctor, index, &base, value.ty) == new);
            if !same {
                return Flow::Unknown;
            }
        }
        base
    }

    /// The flow of a value of type `ty` that `ctor` built of `args`.
    fn built(&self, frame: &Frame<'p>, ctor: DefId, args: &[ExprId], ty: Ty) -> Flow {
        let ty_args = type_args(self.program, ty);
        let declared = field_tys(self.program, ctor);
        let flows: Vec<Flow> = args.iter().map(|&a| self.flow(frame, a)).collect();
        let mut params = self.solve(&declared, &flows, &ty_args);
        self.settle_held(parent(self.program, ctor), &ty_args, &mut params);
        let mut shapes = Vec::new();
        for (param, &arg) in params.into_iter().zip(&ty_args) {
            match param.unwrap_or(Flow::Known(None)) {
                Flow::Known(shape) => shapes.push(shape),
                Flow::Unknown => return self.unknown_flow(arg),
            }
        }
        match self.program.kind(ty) {
            TyKind::Named { def, .. } => Flow::Known(Refine::named(*def, shapes)),
            TyKind::Error
            | TyKind::Never
            | TyKind::Tuple(_)
            | TyKind::Fn { .. }
            | TyKind::Param(_)
            | TyKind::Dyn { .. } => Flow::Unknown,
        }
    }

    /// The flow of field `index` of `ctor` in a value with the flow `base`:
    /// what the type of the field was written with, and what the base's type
    /// arguments hold. `ty` is the field's type.
    fn field_flow(&self, ctor: DefId, index: u32, base: &Flow, ty: Ty) -> Flow {
        let program = self.program;
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        let Some(&declared) = field_tys(program, ctor).get(at) else {
            return Flow::Unknown;
        };
        let written = field_shape(program, ctor, index);
        let Flow::Known(base) = base else {
            // A field whose type names no parameter is as it is written.
            return if has_param(program, declared) {
                self.unknown_flow(ty)
            } else {
                Flow::Known(written)
            };
        };
        let args: Vec<Option<Flow>> = match base {
            Some(Refine::Named { args, .. }) => {
                args.iter().map(|a| Some(Flow::Known(a.clone()))).collect()
            }
            _ => Vec::new(),
        };
        self.written(declared, written.as_ref(), &args)
    }

    /// The flow of a value of the written type `declared`, whose refined
    /// aliases are `shape`, with the type parameters' flows `params`.
    fn written(&self, declared: Ty, shape: Option<&Refine>, params: &[Option<Flow>]) -> Flow {
        let program = self.program;
        let mut args = Vec::new();
        for (i, param) in params.iter().enumerate() {
            match param {
                Some(Flow::Unknown) if names_param(program, declared, i) => return Flow::Unknown,
                Some(Flow::Known(shape)) => args.push(shape.clone()),
                Some(Flow::Unknown) | None => args.push(None),
            }
        }
        let is_adt = |d: DefId| !program.ctors(d).is_empty();
        let generic = Refine::of_ty(program.types(), declared, &args, &is_adt);
        let written = shape.and_then(|s| s.subst(&args));
        match (written, generic) {
            (a, b) if a == b => Flow::Known(a),
            (Some(one), None) | (None, Some(one)) => Flow::Known(Some(one)),
            _ => Flow::Unknown,
        }
    }

    /// The flows of a callee's type parameters, from those of its arguments:
    /// a value of a type parameter's type is one that an argument held.
    fn solve(&self, declared: &[Ty], flows: &[Flow], ty_args: &[Ty]) -> Vec<Option<Flow>> {
        let mut out = vec![None; ty_args.len()];
        for (&ty, flow) in declared.iter().zip(flows) {
            self.solve_ty(ty, flow, ty_args, &mut out);
        }
        out
    }

    fn solve_ty(&self, declared: Ty, flow: &Flow, ty_args: &[Ty], out: &mut [Option<Flow>]) {
        let program = self.program;
        match program.kind(declared) {
            TyKind::Param(p) => {
                let Some(at) = usize::try_from(p.as_u32()).ok() else {
                    return;
                };
                let Some(&actual) = ty_args.get(at) else {
                    return;
                };
                let flow = if self.may_refine(actual, &mut Vec::new()) {
                    flow.clone()
                } else {
                    Flow::Known(None)
                };
                if let Some(slot) = out.get_mut(at) {
                    *slot = Some(match slot.take() {
                        None => flow,
                        Some(found) => found.join(flow),
                    });
                }
            }
            TyKind::Named { def, args } => {
                for (i, &arg) in args.iter().enumerate() {
                    let inner = flow.part(|shape| argument(shape, *def, i));
                    self.solve_ty(arg, &inner, ty_args, out);
                }
            }
            TyKind::Tuple(elems) => {
                for (i, &elem) in elems.iter().enumerate() {
                    self.solve_ty(elem, &flow.part(|shape| element(shape, i)), ty_args, out);
                }
            }
            // What a function value returns has no shape.
            TyKind::Fn { ret, .. } => self.solve_ty(*ret, &Flow::Unknown, ty_args, out),
            TyKind::Error | TyKind::Never | TyKind::Dyn { .. } => {}
        }
    }

    /// Settles the flows `params` of the type parameters of `to`, a function that
    /// is called or a type that is built, that a handle in it holds values of: what
    /// a handle holds accepts every argument, unless something in it is not known
    /// (D-3093). What a foreign function gives back may be what another call of
    /// it got.
    fn settle_held(&self, to: Option<DefId>, ty_args: &[Ty], params: &mut [Option<Flow>]) {
        let keeps = to.is_some_and(|to| self.program.may_keep(to));
        for (n, (param, &ty)) in params.iter_mut().zip(ty_args).enumerate() {
            if !self.may_refine(ty, &mut Vec::new()) {
                continue;
            }
            if to.is_some_and(|to| holds_in_handle(self.program, to, n)) {
                if *param != Some(Flow::Unknown) {
                    *param = Some(Flow::Known(None));
                }
            } else if keeps {
                *param = Some(Flow::Unknown);
            }
        }
    }

    /// The flows of the parameters of a closure passed as argument `at` of
    /// `crossing`, whose earlier arguments have the flows `before`: what the
    /// callee calls it with. `None` for a parameter that is no function.
    pub(super) fn closure_flows(
        &self,
        crossing: &Crossing<'_>,
        at: usize,
        before: &[Flow],
    ) -> Option<Vec<Flow>> {
        let program = self.program;
        let &declared = crossing.declared.get(at)?;
        let shape = crossing.shapes.get(at).and_then(Option::as_ref);
        let TyKind::Fn { params, .. } = program.kind(declared) else {
            // A type parameter: whatever holds the value may call it.
            let ty = subst(program, declared, crossing.ty_args);
            let TyKind::Fn { params, .. } = program.kind(ty) else {
                return None;
            };
            return Some(params.iter().map(|&p| self.unknown_flow(p)).collect());
        };
        let mut solved = self.solve(crossing.declared, before, crossing.ty_args);
        self.settle_held(crossing.to, crossing.ty_args, &mut solved);
        Some(self.given_flows(params, shape, &solved, crossing.ty_args))
    }

    /// What a place written `params` and `shape` calls a function with: the
    /// flow of each of its arguments, where the callee's type parameters have
    /// the flows `solved`.
    fn given_flows(
        &self,
        params: &[Ty],
        shape: Option<&Refine>,
        solved: &[Option<Flow>],
        ty_args: &[Ty],
    ) -> Vec<Flow> {
        let program = self.program;
        let shapes = match shape {
            Some(Refine::Fn(shapes)) => Some(shapes),
            _ => None,
        };
        params
            .iter()
            .enumerate()
            .map(|(i, &param)| {
                let written = shapes.and_then(|s| s.get(i)).and_then(Option::as_ref);
                let open = solved
                    .iter()
                    .enumerate()
                    .any(|(n, s)| s.is_none() && names_param(program, param, n));
                if open {
                    let ty = subst(program, param, ty_args);
                    if self.may_refine(ty, &mut Vec::new()) {
                        return Flow::Unknown;
                    }
                }
                self.written(param, written, solved)
            })
            .collect()
    }

    /// The obligations of the values `args`, whose flows are `flows`, where
    /// they cross the written types of `crossing`. `proved` has, of each closure
    /// written among them, what its body was proved for. `skip` marks the functions
    /// whose arguments a model proves (D-2545).
    pub(super) fn cross(
        &mut self,
        frame: &Frame<'p>,
        crossing: &Crossing<'_>,
        args: &[ExprId],
        flows: &[Flow],
        proved: &[Option<Vec<Flow>>],
        skip: &[bool],
    ) {
        if self.def_depth > 0 {
            return;
        }
        let mut params = self.solve(crossing.declared, flows, crossing.ty_args);
        // The type parameters of which a handle holds values, and whether it is
        // one that the call gets.
        let mut held = Vec::new();
        for (n, param) in params.iter_mut().enumerate() {
            let holds = crossing
                .to
                .is_some_and(|to| holds_in_handle(self.program, to, n));
            let refines = |&ty: &Ty| self.may_refine(ty, &mut Vec::new());
            if holds && crossing.ty_args.get(n).is_some_and(refines) {
                *param = Some(Flow::Known(None));
                let declared = crossing.declared.iter();
                let given = declared
                    .copied()
                    .any(|ty| in_handle(self.program, ty, n, &mut Vec::new()));
                held.push((n, given));
            }
        }
        for (i, ((&arg, flow), &declared)) in
            args.iter().zip(flows).zip(crossing.declared).enumerate()
        {
            self.crosses_into_handle(frame, arg, flow, declared, &held, crossing.ty_args);
            if skip.get(i).copied().unwrap_or(false) {
                continue;
            }
            // Of a handle that the call only gets nothing goes in here.
            if *flow == Flow::Unknown
                && held
                    .iter()
                    .any(|&(n, _)| names_param(self.program, declared, n))
                && !held
                    .iter()
                    .any(|&(n, _)| outside_handle(self.program, declared, n))
            {
                continue;
            }
            let shape = crossing.shapes.get(i).and_then(Option::as_ref);
            let proved = proved.get(i).and_then(Option::as_deref);
            let place = self.written(declared, shape, &params);
            if place == Flow::Unknown
                && let TyKind::Fn { params: of, .. } = self.program.kind(declared)
            {
                // What is known of one argument is not lost with what is not
                // known of another (D-3023).
                let given = self.given_flows(of, shape, &params, crossing.ty_args);
                self.cross_parts(frame, arg, flow, proved, &given);
            } else {
                self.cross_one(frame, arg, flow, proved, &place);
            }
        }
    }

    /// The obligation, never proved, of the argument `id` of the declared type
    /// `declared`, whose flow is `flow`, where a function in it gives function
    /// values of which nothing is known to a handle that the call gets too: one of
    /// the type parameters `held`, each with whether the call gets the handle.
    fn crosses_into_handle(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        flow: &Flow,
        declared: Ty,
        held: &[(usize, bool)],
        ty_args: &[Ty],
    ) {
        if *flow == Flow::Unknown || held.is_empty() {
            return;
        }
        let own = self.solve(&[declared], std::slice::from_ref(flow), ty_args);
        let unknown = held
            .iter()
            .any(|&(n, given)| given && own.get(n) == Some(&Some(Flow::Unknown)));
        if unknown && let Some(expr) = frame.body.expr(id) {
            self.unproved_crossing(
                expr.span,
                Unsupported(
                    "what this function gives goes into a handle, and its refined aliases are not \
                     known"
                        .to_owned(),
                ),
            );
        }
    }

    /// The obligation of the value of `id`, whose flow is `flow`, where it
    /// crosses into a place with the flow `place`. `proved` is what the body of
    /// a closure written there was proved for: its arguments' flows, or any
    /// argument for `None`.
    pub(super) fn cross_one(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        flow: &Flow,
        proved: Option<&[Flow]>,
        place: &Flow,
    ) {
        if self.def_depth > 0 {
            return;
        }
        // Mixed values of one type parameter: what reads one reports it.
        let Flow::Known(place) = place else {
            return;
        };
        let Some(expr) = frame.body.expr(id) else {
            return;
        };
        let ty = subst(self.program, expr.ty, &frame.subst);
        let mut flow = flow.clone();
        if let ExprKind::Closure { params, .. } = &expr.kind {
            let accepts = (0..params.len()).map(|i| {
                let gets = parameter(place.as_ref(), i);
                still_accepts(&expr.kind, i, None, proved, gets.as_ref())
            });
            flow = Flow::Known(Refine::fun(accepts.collect()));
        } else if let Flow::Known(Some(Refine::Fn(accepts))) = &mut flow {
            for (i, accepts) in accepts.iter_mut().enumerate() {
                let gets = parameter(place.as_ref(), i);
                *accepts = still_accepts(&expr.kind, i, accepts.take(), proved, gets.as_ref());
            }
        }
        self.crosses(expr.span, &flow, |encoder, have, goals| {
            encoder.fits(have, place.as_ref(), ty, goals)
        });
    }

    /// The obligation of the function `id`, whose flow is `flow`, where the
    /// place calls it with arguments of the flows `given`.
    fn cross_parts(
        &mut self,
        frame: &Frame<'p>,
        id: ExprId,
        flow: &Flow,
        proved: Option<&[Flow]>,
        given: &[Flow],
    ) {
        let Some(expr) = frame.body.expr(id) else {
            return;
        };
        let ty = subst(self.program, expr.ty, &frame.subst);
        let TyKind::Fn { params, .. } = self.program.kind(ty) else {
            return;
        };
        self.crosses(expr.span, flow, |encoder, have, goals| {
            for (i, (&param, gets)) in params.iter().zip(given).enumerate() {
                let known = match gets {
                    Flow::Known(gets) => gets.as_ref(),
                    Flow::Unknown => None,
                };
                let accepts = still_accepts(&expr.kind, i, parameter(have, i), proved, known);
                if *gets == Flow::Unknown
                    && (accepts.is_some() || encoder.may_refine(param, &mut Vec::new()))
                {
                    return Err(Unsupported(
                        "the refined aliases of what this function gets are not known".to_owned(),
                    ));
                }
                encoder.accepts(accepts.as_ref(), known, param, goals)?;
            }
            Ok(())
        });
    }

    /// States what `fits` finds of a function value with the flow `flow` that
    /// crosses into a place at `span`.
    pub(super) fn crosses(
        &mut self,
        span: Span,
        flow: &Flow,
        fits: impl FnOnce(
            &mut Self,
            Option<&Refine>,
            &mut Vec<(Refine, String)>,
        ) -> Result<(), Unsupported>,
    ) {
        let Flow::Known(have) = flow else {
            self.unproved_crossing(
                span,
                Unsupported("the refined aliases of this function value are not known".to_owned()),
            );
            return;
        };
        let mut goals = Vec::new();
        if let Err(why) = fits(self, have.as_ref(), &mut goals) {
            self.unproved_crossing(span, why);
            return;
        }
        for (shape, goal) in goals {
            let text = self.refine_text(&shape);
            self.obligation(
                Kind::Precondition,
                Ok(goal),
                span,
                format!(
                    "a function value in `{}` may get an argument that breaks its own type: {text}",
                    self.short()
                ),
                "the place it goes to allows other arguments".to_owned(),
            );
        }
    }

    fn unproved_crossing(&mut self, span: Span, why: Unsupported) {
        self.obligation(
            Kind::Precondition,
            Err(why),
            span,
            format!(
                "a function value in `{}` may get an argument that breaks its own type",
                self.short()
            ),
            "the place it goes to may allow other arguments".to_owned(),
        );
    }

    /// The conditions under which function values of the shape `have` inside
    /// a value of `ty` accept every argument that the shape `place` allows.
    pub(super) fn fits(
        &mut self,
        have: Option<&Refine>,
        place: Option<&Refine>,
        ty: Ty,
        goals: &mut Vec<(Refine, String)>,
    ) -> Result<(), Unsupported> {
        if have == place {
            return Ok(());
        }
        let program = self.program;
        let have = strip(have);
        let place = strip(place);
        match program.kind(ty) {
            TyKind::Fn { params, .. } => {
                for (i, &param) in params.iter().enumerate() {
                    let (accepts, gets) = (parameter(have, i), parameter(place, i));
                    self.accepts(accepts.as_ref(), gets.as_ref(), param, goals)?;
                }
                Ok(())
            }
            TyKind::Tuple(elems) => {
                for (i, &elem) in elems.iter().enumerate() {
                    let have = have.and_then(|shape| element(shape, i));
                    let place = place.and_then(|shape| element(shape, i));
                    self.fits(have.as_ref(), place.as_ref(), elem, goals)?;
                }
                Ok(())
            }
            TyKind::Named { def, args } => {
                let inside = calls_with_params(program, *def);
                for (i, &arg) in args.iter().enumerate() {
                    let held = is_held(program, *def, i, &mut Vec::new());
                    let have = have.and_then(|shape| argument(shape, *def, i));
                    let place = place.and_then(|shape| argument(shape, *def, i));
                    if have == place {
                        continue;
                    }
                    if inside {
                        return Err(Unsupported(format!(
                            "a function in `{}` takes values of its type parameters",
                            program.short_name(*def)
                        )));
                    }
                    if held {
                        return Err(Unsupported(format!(
                            "`{}` is a handle, which another place may use",
                            program.short_name(*def)
                        )));
                    }
                    self.fits(have.as_ref(), place.as_ref(), arg, goals)?;
                }
                Ok(())
            }
            TyKind::Error | TyKind::Never | TyKind::Param(_) | TyKind::Dyn { .. } => Ok(()),
        }
    }

    /// The conditions under which a parameter of the type `param` with the shape
    /// `accepts` takes every argument that the shape `gets` allows.
    pub(super) fn accepts(
        &mut self,
        accepts: Option<&Refine>,
        gets: Option<&Refine>,
        param: Ty,
        goals: &mut Vec<(Refine, String)>,
    ) -> Result<(), Unsupported> {
        if accepts == gets {
            return Ok(());
        }
        if let Some(shape) = accepts.and_then(Refine::check_part)
            && Some(&shape) != gets.and_then(Refine::check_part).as_ref()
        {
            let x = self.constant("arg", param)?;
            let given = match gets.and_then(Refine::check_part) {
                Some(gets) => self.holds(&gets, &x, param, &[])?,
                None => "true".to_owned(),
            };
            let holds = self.holds(&shape, &x, param, &[])?;
            goals.push((shape, implies(&given, &holds)));
        }
        // The argument itself crosses the other way.
        let gets = gets.and_then(Refine::wrap_part);
        let accepts = accepts.and_then(Refine::wrap_part);
        self.fits(gets.as_ref(), accepts.as_ref(), param, goals)
    }

    /// The obligations of the operands `args` of an operator, or of a value
    /// that a string interpolates, where they cross the types of the
    /// parameters of `def`, which the program calls.
    pub(super) fn cross_operands(
        &mut self,
        frame: &Frame<'p>,
        def: DefId,
        ty_args: &[Ty],
        args: &[ExprId],
    ) {
        let program = self.program;
        let Some((sig, (_, contract))) = program.fn_sig(def).zip(program.requires_of(def)) else {
            return;
        };
        let declared: Vec<Ty> = sig.params.iter().map(|p| p.ty).collect();
        let shapes: Vec<Option<Refine>> = contract
            .params
            .iter()
            .map(|p| p.as_ref().map(|r| r.shape.clone()))
            .collect();
        if !shapes.iter().flatten().any(Refine::wraps_functions) {
            return;
        }
        let crossing = Crossing {
            declared: &declared,
            shapes: &shapes,
            ty_args,
            to: Some(def),
        };
        let flows: Vec<Flow> = args.iter().map(|&a| self.flow(frame, a)).collect();
        self.cross(frame, &crossing, args, &flows, &[], &[]);
    }

    /// Records the flows of the names that `pat` binds in a value with the
    /// flow `flow`.
    pub(super) fn bind_flows(&self, frame: &mut Frame<'p>, pat: &Pat, flow: &Flow) {
        if self.def_depth > 0 {
            return;
        }
        match &pat.kind {
            PatKind::Bind(local) => self.bind_flow(frame, *local, flow),
            PatKind::As { pat, local } => {
                self.bind_flow(frame, *local, flow);
                self.bind_flows(frame, pat, flow);
            }
            PatKind::Ctor { ctor, fields } => {
                for (index, field) in fields {
                    let field_ty = subst(self.program, field.ty, &frame.subst);
                    let inner = self.field_flow(*ctor, *index, flow, field_ty);
                    self.bind_flows(frame, field, &inner);
                }
            }
            PatKind::Tuple(pats) => {
                for (i, elem) in pats.iter().enumerate() {
                    let inner = flow.part(|shape| element(shape, i));
                    self.bind_flows(frame, elem, &inner);
                }
            }
            PatKind::List {
                prefix,
                rest,
                suffix,
            } => {
                let inner = flow.part(|shape| argument(shape, cheby_iface::builtin::LIST, 0));
                for elem in prefix.iter().chain(suffix.iter()) {
                    self.bind_flows(frame, elem, &inner);
                }
                if let Some(rest) = rest {
                    self.bind_flows(frame, rest, flow);
                }
            }
            PatKind::Or(alternatives) => {
                // A name is one local in every alternative.
                let mut joined: FxHashMap<LocalId, Flow> = FxHashMap::default();
                let mut order: Vec<LocalId> = Vec::new();
                for alternative in alternatives {
                    let mut inner = frame.clone();
                    self.bind_flows(&mut inner, alternative, flow);
                    let mut locals = Vec::new();
                    pat_locals(alternative, &mut locals);
                    for local in locals {
                        let found = inner.flows.get(&local).cloned().unwrap_or(Flow::Unknown);
                        let flow = if let Some(before) = joined.remove(&local) {
                            before.join(found)
                        } else {
                            order.push(local);
                            found
                        };
                        joined.insert(local, flow);
                    }
                }
                for local in order {
                    if let Some(flow) = joined.remove(&local) {
                        self.bind_flow(frame, local, &flow);
                    }
                }
            }
            PatKind::Wild | PatKind::Lit(_) | _ => {}
        }
    }

    fn bind_flow(&self, frame: &mut Frame<'p>, local: LocalId, flow: &Flow) {
        let ty = frame.body.local(local).map_or(Ty::ERROR, |l| l.ty);
        let ty = subst(self.program, ty, &frame.subst);
        let flow = if self.may_refine(ty, &mut Vec::new()) {
            flow.clone()
        } else {
            Flow::Known(None)
        };
        frame.flows.insert(local, flow);
    }
}

/// What parameter `i` of the function `kind` that crosses a place accepts,
/// without what is reported of the function itself: of the shape `accepts`,
/// where the place gives it `gets`. `proved` is what the body of a closure was
/// proved for.
fn still_accepts(
    kind: &ExprKind,
    i: usize,
    accepts: Option<Refine>,
    proved: Option<&[Flow]>,
    gets: Option<&Refine>,
) -> Option<Refine> {
    // One without a written type is what the closure's body was proved for,
    // which the arguments after it may still have changed. The checks of the
    // others are proved there.
    if let ExprKind::Closure { params, .. } = kind {
        if let Some(refined) = params.get(i).and_then(|p| p.refine.as_ref()) {
            return refined.shape.wrap_part();
        }
        return match proved.and_then(|p| p.get(i)) {
            // The body reports what it does with it.
            Some(Flow::Unknown) => gets.cloned(),
            Some(Flow::Known(shape)) => shape.clone(),
            None => None,
        };
    }
    // One with refined parameters is no value where the place says nothing of
    // them, which its name reports (D-2553).
    if matches!(kind, ExprKind::FnRef { .. }) && !gets.is_some_and(Refine::checks_value) {
        return accepts.as_ref().and_then(Refine::wrap_part);
    }
    accepts
}

/// The shape of parameter `i` of a function with the shape `shape`.
fn parameter(shape: Option<&Refine>, i: usize) -> Option<Refine> {
    match strip(shape) {
        Some(Refine::Fn(params)) => params.get(i).cloned().flatten(),
        _ => None,
    }
}

/// The shape of element `i` of a tuple with the shape `shape`.
fn element(shape: &Refine, i: usize) -> Option<Refine> {
    if let Refine::Tuple(parts) = strip(Some(shape))? {
        parts.get(i).cloned().flatten()
    } else {
        None
    }
}

/// The shape of type argument `i` of a value of the type `def` with the
/// shape `shape`.
fn argument(shape: &Refine, def: DefId, i: usize) -> Option<Refine> {
    match strip(Some(shape))? {
        Refine::List(inner) | Refine::Set(inner) => (i == 0).then(|| (**inner).clone()),
        Refine::Map { key, value } => if i == 0 { key } else { value }.as_deref().cloned(),
        Refine::Named { def: of, args } => (*of == def)
            .then(|| args.get(i).cloned().flatten())
            .flatten(),
        Refine::Param(_) | Refine::Check { .. } | Refine::Tuple(_) | Refine::Fn(_) => None,
    }
}

/// `shape` without the refined aliases around it, whose definitions hold the
/// function types.
fn strip(shape: Option<&Refine>) -> Option<&Refine> {
    match shape {
        Some(Refine::Check { inner, .. }) => strip(inner.as_deref()),
        other => other,
    }
}

/// The declared types of the fields of `ctor`.
pub(crate) fn field_tys(program: &Program<'_>, ctor: DefId) -> Vec<Ty> {
    match program.item(ctor).map(|i| &i.sig) {
        Some(ItemSig::Ctor(sig)) => match &sig.fields {
            cheby_iface::CtorFields::Unit => Vec::new(),
            cheby_iface::CtorFields::Positional(tys) => tys.to_vec(),
            cheby_iface::CtorFields::Named(fields) => fields.iter().map(|&(_, t)| t).collect(),
        },
        _ => Vec::new(),
    }
}

/// The function types with refined parameters written in field `index` of
/// `ctor`.
pub(super) fn field_shape(program: &Program<'_>, ctor: DefId, index: u32) -> Option<Refine> {
    match program.item(ctor).map(|i| &i.sig) {
        Some(ItemSig::Ctor(sig)) => sig
            .wraps
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, shape)| shape.clone()),
        _ => None,
    }
}

/// The shapes of [`field_shape`] of every field of `ctor`.
pub(super) fn field_shapes(program: &Program<'_>, ctor: DefId) -> Vec<Option<Refine>> {
    (0_u32..)
        .zip(field_tys(program, ctor))
        .map(|(index, _)| field_shape(program, ctor, index))
        .collect()
}

/// Whether `ty` names a type parameter.
fn has_param(program: &Program<'_>, ty: Ty) -> bool {
    match program.kind(ty) {
        TyKind::Param(_) => true,
        TyKind::Named { args: tys, .. } | TyKind::Tuple(tys) | TyKind::Dyn { args: tys, .. } => {
            tys.iter().any(|&t| has_param(program, t))
        }
        TyKind::Fn { params, ret } => {
            params.iter().any(|&t| has_param(program, t)) || has_param(program, *ret)
        }
        TyKind::Error | TyKind::Never => false,
    }
}

/// Whether `ty` names type parameter `n`.
fn names_param(program: &Program<'_>, ty: Ty, n: usize) -> bool {
    match program.kind(ty) {
        TyKind::Param(p) => usize::try_from(p.as_u32()) == Ok(n),
        TyKind::Named { args: tys, .. } | TyKind::Tuple(tys) | TyKind::Dyn { args: tys, .. } => {
            tys.iter().any(|&t| names_param(program, t, n))
        }
        TyKind::Fn { params, ret } => {
            params.iter().any(|&t| names_param(program, t, n)) || names_param(program, *ret, n)
        }
        TyKind::Error | TyKind::Never => false,
    }
}

/// The key of a value that code running meanwhile reads (D-1044), which holds
/// only its default: a call with the key gives or changes the value.
const KEY: &str = "std::context::Key";

/// Whether `to`, a function that is called or a type that is built, has a handle
/// that holds values of its type parameter `n`: among the function's arguments and
/// in its result, or in a value of the type.
fn holds_in_handle(program: &Program<'_>, to: DefId, n: usize) -> bool {
    match program.fn_sig(to) {
        Some(sig) => sig
            .params
            .iter()
            .map(|p| p.ty)
            .chain([sig.ret])
            .any(|ty| in_handle(program, ty, n, &mut Vec::new())),
        None => is_held(program, to, n, &mut Vec::new()),
    }
}

/// Whether a handle in a value of `ty` holds values of the type parameter `n`. A
/// `dyn` value may hold one. What a closure captured shows only in what its
/// calls give, of which nothing is known.
fn in_handle(program: &Program<'_>, ty: Ty, n: usize, seen: &mut Vec<(DefId, usize)>) -> bool {
    match program.kind(ty) {
        TyKind::Named { def, args } => args.iter().enumerate().any(|(i, &arg)| {
            in_handle(program, arg, n, seen)
                || names_param(program, arg, n) && is_held(program, *def, i, seen)
        }),
        TyKind::Dyn { .. } => names_param(program, ty, n),
        TyKind::Tuple(tys) => tys.iter().any(|&ty| in_handle(program, ty, n, seen)),
        TyKind::Fn { params, ret } => {
            params.iter().any(|&ty| in_handle(program, ty, n, seen))
                || in_handle(program, *ret, n, seen)
        }
        TyKind::Error | TyKind::Never | TyKind::Param(_) => false,
    }
}

/// Whether `ty` names the type parameter `n` elsewhere than under a handle.
fn outside_handle(program: &Program<'_>, ty: Ty, n: usize) -> bool {
    match program.kind(ty) {
        TyKind::Param(p) => usize::try_from(p.as_u32()) == Ok(n),
        TyKind::Named { def, args } => args.iter().enumerate().any(|(i, &arg)| {
            outside_handle(program, arg, n) && !is_held(program, *def, i, &mut Vec::new())
        }),
        TyKind::Tuple(tys) => tys.iter().any(|&ty| outside_handle(program, ty, n)),
        TyKind::Fn { params, ret } => {
            params.iter().any(|&ty| outside_handle(program, ty, n))
                || outside_handle(program, *ret, n)
        }
        TyKind::Error | TyKind::Never | TyKind::Dyn { .. } => false,
    }
}

/// Whether a value of the type `def` is or has a handle that holds values of the
/// type's parameter `n`.
fn is_held(program: &Program<'_>, def: DefId, n: usize, seen: &mut Vec<(DefId, usize)>) -> bool {
    if super::super::sorts::is_external(program, def) || program.path(def) == KEY {
        return true;
    }
    if seen.contains(&(def, n)) {
        return false;
    }
    seen.push((def, n));
    program
        .ctors(def)
        .into_iter()
        .flat_map(|ctor| field_tys(program, ctor))
        .any(|ty| in_handle(program, ty, n, seen))
}

/// The type of the constructor `ctor`.
fn parent(program: &Program<'_>, ctor: DefId) -> Option<DefId> {
    let parent = program.item(ctor)?.parent?;
    Some(DefId::new(ctor.module, parent))
}

/// Whether a value of the type `def` can hold a function that takes values of
/// the type's parameters, so what one argument of the type allows is not only
/// what the value gives.
fn calls_with_params(program: &Program<'_>, def: DefId) -> bool {
    fn under(program: &Program<'_>, ty: Ty, seen: &mut Vec<DefId>) -> bool {
        match program.kind(ty) {
            TyKind::Fn { params, ret } => {
                params.iter().any(|&p| has_param(program, p)) || under(program, *ret, seen)
            }
            TyKind::Tuple(elems) => elems.iter().any(|&e| under(program, e, seen)),
            TyKind::Named { def, args } => {
                args.iter().any(|&a| under(program, a, seen)) || of(program, *def, seen)
            }
            TyKind::Error | TyKind::Never | TyKind::Param(_) | TyKind::Dyn { .. } => false,
        }
    }
    fn of(program: &Program<'_>, def: DefId, seen: &mut Vec<DefId>) -> bool {
        if seen.contains(&def) {
            return false;
        }
        seen.push(def);
        program
            .ctors(def)
            .into_iter()
            .flat_map(|c| field_tys(program, c))
            .any(|t| under(program, t, seen))
    }
    of(program, def, &mut Vec::new())
}

/// Whether the alias target `target`, whose type parameters stand for any
/// type, can be `ty`.
fn stands_for(program: &Program<'_>, target: Ty, ty: Ty) -> bool {
    if target == ty {
        return true;
    }
    match (program.kind(target), program.kind(ty)) {
        (TyKind::Param(_), _) => true,
        (TyKind::Named { def: a, args: x }, TyKind::Named { def: b, args: y }) => {
            a == b
                && x.iter()
                    .zip(y.iter())
                    .all(|(&x, &y)| stands_for(program, x, y))
        }
        (TyKind::Tuple(x), TyKind::Tuple(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(&x, &y)| stands_for(program, x, y))
        }
        (TyKind::Fn { params: x, ret: r }, TyKind::Fn { params: y, ret: s }) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(&x, &y)| stands_for(program, x, y))
                && stands_for(program, *r, *s)
        }
        _ => false,
    }
}

/// The targets of the refined aliases of the program's modules.
pub(super) fn refined_targets(program: &Program<'_>) -> Vec<Ty> {
    let mut out = Vec::new();
    for (module, _) in program.input.modules().iter() {
        let Some(iface) = program.input.interfaces().get(module) else {
            continue;
        };
        for item in &iface.items {
            if let ItemSig::Alias(def) = &item.sig
                && def.refinement.is_some()
                && !out.contains(&def.target)
            {
                out.push(def.target);
            }
        }
    }
    out
}

/// Whether the value of `body`'s expression `id` is a function written or
/// named right there, which what it crosses decides.
pub(super) fn written_function(body: &Body, id: ExprId) -> bool {
    matches!(
        body.expr(id).map(|e| &e.kind),
        Some(ExprKind::Closure { .. } | ExprKind::FnRef { .. })
    )
}

/// The locals that `pat` binds.
fn pat_locals(pat: &Pat, out: &mut Vec<LocalId>) {
    match &pat.kind {
        PatKind::Bind(local) => out.push(*local),
        PatKind::As { pat, local } => {
            out.push(*local);
            pat_locals(pat, out);
        }
        PatKind::Ctor { fields, .. } => {
            for (_, field) in fields {
                pat_locals(field, out);
            }
        }
        PatKind::Tuple(pats) | PatKind::Or(pats) => {
            for pat in pats {
                pat_locals(pat, out);
            }
        }
        PatKind::List {
            prefix,
            rest,
            suffix,
        } => {
            for pat in prefix.iter().chain(rest.as_deref()).chain(suffix.iter()) {
                pat_locals(pat, out);
            }
        }
        PatKind::Wild | PatKind::Lit(_) | _ => {}
    }
}
