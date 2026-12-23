//! The calls that check a function's clauses where no call names it
//! (D-2950, D-2952): the value of a function with `requires` clauses, the
//! package that holds one, and the `show` of an interpolated value.
//!
//! Each such call checks the clauses at run time, so it can fail. What cannot
//! be proved for every call is therefore reported, and none of it is a check
//! that a line of `cheby.proofs` names: a build always keeps these checks
//! (D-2956).

use cheby_types::thir::{self, Callee, Dict};

use super::flows::Flow;
use super::{DefId, Encoder, ExprId, ExprKind, Frame, Kind, Span, Ty, TyKind, Unsupported, subst};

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
        let mut stack = thir::held_dicts(kind);
        while let Some(dict) = stack.pop() {
            match dict {
                Dict::Impl { iface, fns, .. } => {
                    for f in fns {
                        stack.extend(f.dicts.iter());
                        if self.program.requires_of(f.def).is_some_and(|(_, c)| {
                            !c.requires.is_empty()
                                || c.params.iter().flatten().any(|r| {
                                    // One whose functions may be called with
                                    // any argument is the caller's to know too.
                                    r.shape.checks_value() || r.shape.takes_functions()
                                })
                        }) {
                            self.package_call(*iface, f.def, span);
                        }
                    }
                }
                Dict::Tuple { elems, .. } => stack.extend(elems.iter()),
                Dict::Embedded { of, .. } => stack.push(of),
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
