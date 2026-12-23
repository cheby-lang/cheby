//! The calls that check a function's clauses where no call names it
//! (D-2950, D-2952): the value of a function with `requires` clauses, the
//! package that holds one, and the `show` of an interpolated value.
//!
//! Each such call checks the clauses at run time, so it can fail. What cannot
//! be proved for every call is therefore reported, and none of it is a check
//! that a line of `cheby.proofs` names: a build always keeps these checks
//! (D-2956), but for a package of a proved pair, which has a line of its own
//! (D-2992, D-2995).

use cheby_types::thir::{self, Callee, Dict};

use super::flows::Flow;
use super::{
    DefId, Encoder, ExprId, ExprKind, Frame, Kind, Settled, Span, Ty, TyKind, Unsupported, subst,
};

impl<'p> Encoder<'p> {
    /// The value of the function `def`, which has `requires` clauses, of type
    /// `ty`: its clauses are proved for every argument, or for those that meet
    /// the refined function type it crosses, as a closure's body is (D-2350,
    /// D-2546).
    pub(super) fn checked_value(
        &mut self,
        def: DefId,
        ty_args: &[Ty],
        ty: Ty,
        crossing: Option<&[Flow]>,
        span: Span,
    ) -> Result<(), Unsupported> {
        let program = self.program;
        let TyKind::Fn { params, .. } = program.kind(ty) else {
            return Err(Unsupported("a function of no function type".to_owned()));
        };
        let first = self.pending.len();
        let (path, args) = (self.pc.len(), self.args.len());
        // Its obligations are no line of the check around them.
        let check = self.check.take();
        let entered = self.constant("enter", Ty::BOOL)?;
        self.args.push(entered.clone());
        self.assume(entered);
        self.closure_depth = self.closure_depth.saturating_add(1);
        let mut values = Vec::with_capacity(params.len());
        for (i, &param) in params.iter().enumerate() {
            let value = self.constant("arg", param)?;
            self.args.push(value.clone());
            if let Some(Flow::Known(Some(shape))) = crossing.and_then(|c| c.get(i))
                && let Some(shape) = shape.check_part()
                && let Ok(holds) = self.holds(&shape, &value, param, &[])
            {
                self.assume(holds);
            }
            values.push((value, param));
        }
        self.precondition(def, ty_args, &values, span);
        self.closure_depth = self.closure_depth.saturating_sub(1);
        self.args.truncate(args);
        self.pc.truncate(path);
        self.check = check;
        for stated in self.pending.iter_mut().skip(first) {
            "a call of this value may break it".clone_into(&mut stated.label);
        }
        Ok(())
    }

    /// The packages that the expression `kind` at `span` hands on: a call
    /// through one that holds a function with `requires` clauses checks them
    /// on arguments that the prover does not know.
    pub(super) fn held_packages(&mut self, kind: &ExprKind, span: Span) {
        if self.def_depth > 0 {
            return;
        }
        let held = thir::held_dicts(kind).into_iter();
        let mut stack: Vec<(&Dict, Option<DefId>)> = held.map(|dict| (dict, None)).collect();
        while let Some((dict, embedded)) = stack.pop() {
            match dict {
                Dict::Impl { iface, ty, fns } => {
                    let iface = embedded.unwrap_or(*iface);
                    // The proof of the pair covers the clauses, or its error
                    // says that they may fail (D-2995).
                    let settled = match self.program.kind(*ty) {
                        TyKind::Named { def, .. } => self.facts_of.pairs.get(&(iface, *def)),
                        TyKind::Tuple(_)
                        | TyKind::Fn { .. }
                        | TyKind::Param(_)
                        | TyKind::Dyn { .. }
                        | TyKind::Never
                        | TyKind::Error => None,
                    };
                    let known = matches!(settled, Some(Settled::Proved | Settled::Reported));
                    for f in fns {
                        stack.extend(f.dicts.iter().map(|dict| (dict, None)));
                        if !known && self.program.asks(f.def) {
                            self.package_call(iface, f.def, span);
                        }
                    }
                }
                Dict::Tuple { elems, .. } => {
                    stack.extend(elems.iter().map(|dict| (dict, None)));
                }
                Dict::Embedded { of, iface } => stack.push((of, embedded.or(Some(*iface)))),
                Dict::Param { .. } | Dict::Dyn { .. } => {}
            }
        }
    }

    /// The obligation of the calls of `def` through a package of `iface`.
    fn package_call(&mut self, iface: DefId, def: DefId, span: Span) {
        let (name, iface) = (self.program.short_name(def), self.program.short_name(iface));
        let check = self.check.take();
        self.obligation(
            Kind::Precondition,
            Err(Unsupported(format!(
                "the arguments of the calls of `{name}` through `{iface}` are not known"
            ))),
            span,
            format!("a precondition of `{name}` may fail in a call through `{iface}`"),
            format!("this makes `{name}` callable through `{iface}`"),
        );
        self.check = check;
    }

    /// The call of the `show` that an interpolated `value` of type `ty` makes:
    /// its precondition, and its measure in a recursion (D-3006).
    pub(super) fn shown_call(
        &mut self,
        frame: &Frame<'p>,
        show: Option<&Callee>,
        (id, value, ty): (ExprId, &str, Ty),
        span: Span,
    ) {
        let Some(Callee::Fn { def, ty_args, .. }) = show else {
            return;
        };
        let ty_args: Vec<Ty> = ty_args
            .iter()
            .map(|&t| subst(self.program, t, &frame.subst))
            .collect();
        let check = self.check.take();
        self.cross_operands(frame, *def, &ty_args, &[id]);
        self.precondition(*def, &ty_args, &[(value.to_owned(), ty)], span);
        self.termination(*def, &[value.to_owned()], &ty_args, span);
        self.check = check;
    }
}
