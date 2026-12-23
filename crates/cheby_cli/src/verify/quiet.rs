//! Whether a condition can be left out of a build (§13.14.7, D-2963): what is
//! left out is evaluated no more, so nothing that its evaluation reaches may
//! be able to panic. The proof of a condition says only that it is true once it
//! has a value.

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::{DefId, Ty, TyKind};
use cheby_types::checks::self_call;
use cheby_types::thir::{
    self, BinOpKind, Body, Callee, Check, Contract, Dict, Expr, ExprId, ExprKind, Lit, OpImpl,
    Refined, Stmt,
};

use super::encode::{self, Condition, Facts, Level, Reach, Settled};
use super::program::Program;

/// What a run found of the items that conditions reach.
#[derive(Debug, Default)]
pub(crate) struct Failed {
    /// The functions and the checks of types that state something that is not
    /// proved.
    pub(crate) items: BTreeSet<DefId>,
    /// The functions whose `requires` clauses do.
    pub(crate) requires: BTreeSet<DefId>,
}

/// The walk over what a condition evaluates.
pub(crate) struct Walk<'a, 'p> {
    program: &'a Program<'p>,
    facts: &'a Facts,
    level: Level,
    seen: BTreeSet<Item>,
    /// The verified functions and checks that it reached.
    pub(crate) verified: BTreeSet<DefId>,
    /// The verified functions whose `requires` clauses it reached.
    pub(crate) requires: BTreeSet<DefId>,
    /// What may panic for all that is proved.
    pub(crate) unverified: BTreeSet<DefId>,
    /// Whether the condition is a clause of an interface, for a line of a pair,
    /// whose hash has the functions in the packages that are handed on (D-3046).
    of_pair: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Function(DefId),
    Condition(Condition),
}

impl std::fmt::Debug for Walk<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Walk")
            .field("verified", &self.verified)
            .field("unverified", &self.unverified)
            .finish_non_exhaustive()
    }
}

impl<'a, 'p> Walk<'a, 'p> {
    pub(crate) fn new(program: &'a Program<'p>, facts: &'a Facts, level: Level) -> Self {
        Self {
            program,
            facts,
            level,
            seen: BTreeSet::new(),
            verified: BTreeSet::new(),
            requires: BTreeSet::new(),
            unverified: BTreeSet::new(),
            of_pair: false,
        }
    }

    /// A walk over the same program that has reached nothing.
    pub(crate) fn fresh(&self) -> Self {
        Self::new(self.program, self.facts, self.level)
    }

    /// Whether nothing that the walk reached may panic, by what `failed` says
    /// of the verified items.
    pub(crate) fn is_quiet(&self, failed: &Failed) -> bool {
        self.unverified.is_empty()
            && self.verified.is_disjoint(&failed.items)
            && self.requires.is_disjoint(&failed.requires)
    }

    /// Walks what `check` of `body`, the body of the verified function `of`,
    /// evaluates: `conditions` are those written elsewhere.
    pub(crate) fn check<'c>(
        &mut self,
        of: DefId,
        body: &Body,
        check: Check,
        conditions: impl Iterator<Item = &'c Condition>,
    ) {
        for &condition in conditions {
            match condition {
                Condition::Local(local) => {
                    for expr in &body.exprs {
                        if let ExprKind::LocalFn {
                            local: named,
                            body: inner,
                            ..
                        } = &expr.kind
                            && *named == local
                            && let Some(ExprKind::Contracted { contract, .. }) =
                                body.expr(*inner).map(|e| &e.kind)
                        {
                            let roots = contract.requires.iter().map(|c| c.cond).collect();
                            self.exprs(body, roots, of, true, None);
                        }
                    }
                }
                Condition::Alias(_) | Condition::Invariant(_) | Condition::Requires(_) => {
                    self.condition(condition);
                }
            }
        }
        if let Check::Ensures { at, clause } = check
            && let Some(ExprKind::Contracted { contract, .. }) = body.expr(at).map(|e| &e.kind)
            && let Some(clause) = usize::try_from(clause)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| contract.ensures.get(n))
        {
            self.exprs(body, vec![clause.cond], of, true, None);
        }
    }

    /// Walks a condition that is written outside the body that checks it.
    fn condition(&mut self, condition: Condition) {
        if !self.seen.insert(Item::Condition(condition)) {
            return;
        }
        let program = self.program;
        let (of, body, roots) = match condition {
            Condition::Alias(def) | Condition::Invariant(def) => {
                let check = if matches!(condition, Condition::Alias(_)) {
                    program.alias_check_fn(def)
                } else {
                    program.ctor_check_fn(def)
                };
                let Some((check, body)) = check.and_then(|f| Some((f.def, f.body.as_ref()?)))
                else {
                    return;
                };
                if self.facts.is_verified(def.module) {
                    self.verified.insert(check);
                }
                (def, body, vec![body.value])
            }
            Condition::Requires(def) => {
                let Some((body, contract)) = program.requires_of(def) else {
                    return;
                };
                for refined in contract.params.iter().flatten() {
                    self.refined(refined);
                }
                if self.facts.is_verified(def.module) {
                    self.requires.insert(def);
                }
                let roots = contract.requires.iter().map(|c| c.cond).collect();
                (def, body, roots)
            }
            Condition::Local(_) => return,
        };
        if !program.is_std(of) {
            let verified = self.facts.is_verified(of.module);
            self.exprs(body, roots, of, verified, None);
        }
    }

    fn refined(&mut self, refined: &Refined) {
        let mut aliases = Vec::new();
        refined.shape.walk(&mut |part| {
            if let cheby_iface::Refine::Check { alias, .. } = part {
                aliases.push(*alias);
            }
        });
        for alias in aliases {
            self.condition(Condition::Alias(alias));
        }
    }

    /// Walks the function `def`, which a condition calls.
    fn function(&mut self, def: DefId) {
        let program = self.program;
        if !self.seen.insert(Item::Function(def)) {
            return;
        }
        let verified = self.facts.is_verified(def.module);
        if program.is_std(def) && program.is_whole_std() {
            self.std_function(def);
            return;
        }
        if program.is_std(def) && !verified {
            // Std says in its contracts where a function panics, but for its
            // overflow, which only a model knows (D-2544).
            // The line of a pair has the body of one that compares or writes.
            let plain = self.of_pair && self.is_plain(def);
            if !plain && encode::may_panic_unsaid(program, def) {
                self.unverified.insert(def);
            }
            return;
        }
        // The body of a function that is no definition is in no line's hash.
        if !program.is_logical(def) {
            self.unverified.insert(def);
        }
        let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref()) else {
            self.unverified.insert(def);
            return;
        };
        if verified {
            self.verified.insert(def);
            // What it needs to have a value is stated only when the prover
            // knew that a condition calls it (D-3000).
            if !self.facts.serves_contracts(def) {
                self.unverified.insert(def);
            }
        } else if !encode::ends_by_shape(self.program, body, def) {
            self.unverified.insert(def);
        }
        self.exprs(body, vec![body.value], def, verified, None);
    }

    /// Walks the function `def` of std in a run over std itself, which has the
    /// bodies. A call through a bound counts for nothing (D-3046): the clause
    /// repeats the comparisons that the call before it made, the other way
    /// round, and their packages have evaluated those already.
    fn std_function(&mut self, def: DefId) {
        let program = self.program;
        if !encode::may_panic_unsaid(program, def) {
            return;
        }
        let Some(body) = program.fn_def(def).and_then(|f| f.body.as_ref()) else {
            self.unverified.insert(def);
            return;
        };
        if !encode::ends_by_shape(self.program, body, def) {
            self.unverified.insert(def);
        }
        for expr in &body.exprs {
            let is_bound = matches!(
                &expr.kind,
                ExprKind::Call {
                    callee: Callee::Iface { .. },
                    ..
                }
            );
            if !is_bound && self.may_panic(body, &expr.kind) {
                self.unverified.insert(def);
            }
            for called in encode::reached(&expr.kind) {
                self.function(called);
            }
        }
    }

    /// Walks what the `ensures` clauses of the interface's function `of`
    /// evaluate for a type whose functions are `fns`. The proof of the pair
    /// states what the clauses themselves need.
    pub(crate) fn interface(
        &mut self,
        of: DefId,
        body: &Body,
        contract: &Contract,
        fns: &BTreeMap<&'static str, DefId>,
    ) {
        self.of_pair = true;
        if let Some(refined) = &contract.ret {
            self.refined(refined);
        }
        let roots = contract.ensures.iter().map(|c| c.cond).collect();
        self.exprs(body, roots, of, true, Some(fns));
    }

    /// Walks what the calls of `fns` check before them.
    pub(crate) fn functions(&mut self, fns: impl Iterator<Item = DefId>) {
        for def in fns {
            self.condition(Condition::Requires(def));
        }
    }

    /// Walks the expressions of `body`, the body of `of`, under `roots`. In
    /// the clause of an interface, `on_self` has the type's functions that its
    /// calls on `Self` are of.
    fn exprs(
        &mut self,
        body: &Body,
        roots: Vec<ExprId>,
        of: DefId,
        verified: bool,
        on_self: Option<&BTreeMap<&'static str, DefId>>,
    ) {
        let mut stack = roots;
        while let Some(id) = stack.pop() {
            let Some(expr) = body.expr(id) else {
                continue;
            };
            if let Some(fns) = on_self
                && let Some(f) = self_call(&expr.kind)
            {
                let name = self.program.short_name(f);
                if let Some(&def) = fns.get(name) {
                    self.condition(Condition::Requires(def));
                    self.function(def);
                    stack.extend(expr.kind.children());
                    continue;
                }
            }
            if let Some(def) = encode::named(&expr.kind) {
                self.condition(Condition::Requires(def));
                self.function(def);
            }
            for def in encode::shown_fns(&expr.kind) {
                self.given(def, false);
            }
            for dict in thir::held_dicts(&expr.kind) {
                self.package(dict);
            }
            for ctor in self.built(body, &expr.kind) {
                self.condition(Condition::Invariant(ctor));
            }
            if let ExprKind::Refined { check, .. } = &expr.kind {
                self.refined(check);
            }
            if self.calls_unseen(body, expr) || !verified && self.may_panic(body, &expr.kind) {
                self.unverified.insert(of);
            }
            stack.extend(expr.kind.children());
        }
    }

    /// Walks the functions of the package `dict`, which an expression hands on.
    fn package(&mut self, dict: &Dict) {
        match dict {
            Dict::Impl { iface, ty, fns } => {
                let proved = self.of_pair
                    && matches!(self.program.kind(*ty), TyKind::Named { def, .. }
                        if self.facts.pairs.get(&(*iface, *def)) == Some(&Settled::Proved));
                // A build checks a pair of std that std's own file has not
                // (D-3042), so its function may panic there.
                let is_checked = matches!(self.program.kind(*ty), TyKind::Named { def, .. }
                    if self.program.std_pair(*iface, *def) == Some(false));
                for f in fns {
                    if is_checked {
                        self.unverified.insert(f.def);
                    }
                    self.given(f.def, proved);
                    f.dicts.iter().for_each(|dict| self.package(dict));
                }
            }
            Dict::Embedded { of, .. } => self.package(of),
            Dict::Tuple { elems, .. } => elems.iter().for_each(|dict| self.package(dict)),
            // [`Self::calls_unseen`] has these.
            Dict::Param { .. } | Dict::Dyn { .. } => {}
        }
    }

    /// Walks the function `def` of a package, whose pair with the interface is
    /// `proved`.
    fn given(&mut self, def: DefId, proved: bool) {
        if self.is_plain(def) {
            return;
        }
        // Another function is called with arguments that nobody has proved, and
        // a line of a check has no hash of it.
        if proved && !self.program.asks(def) {
            self.function(def);
        } else {
            self.unverified.insert(def);
        }
    }

    /// Whether `def` is a function of std that compares or writes values of a
    /// type of std, which panics only where a function that it is given does.
    fn is_plain(&self, def: DefId) -> bool {
        self.program.is_std(def) && matches!(self.program.short_name(def), "compare" | "show")
    }

    /// The constructors whose checks evaluating `kind` itself makes.
    fn built(&self, body: &Body, kind: &ExprKind) -> Vec<DefId> {
        if let ExprKind::Ctor { ctor, .. }
        | ExprKind::Record { ctor, .. }
        | ExprKind::Call {
            callee: Callee::Ctor { ctor, .. },
            ..
        } = kind
        {
            return vec![*ctor];
        }
        if let ExprKind::RecordUpdate { base, .. } = kind
            && let Some(base) = body.expr(*base)
            && let TyKind::Named { def, .. } = self.program.kind(base.ty)
        {
            return self.program.ctors(*def);
        }
        Vec::new()
    }

    /// Whether `expr` calls, or gives another function to call, a function
    /// that nothing here names: one of an interface, or a function value that
    /// came from elsewhere. Whoever gives it may give one that panics.
    fn calls_unseen(&self, body: &Body, expr: &Expr) -> bool {
        fn unseen(dict: &Dict) -> bool {
            match dict {
                Dict::Impl { fns, .. } => fns.iter().any(|f| f.dicts.iter().any(unseen)),
                Dict::Embedded { of, .. } => unseen(of),
                Dict::Tuple { elems, .. } => elems.iter().any(unseen),
                Dict::Param { .. } | Dict::Dyn { .. } => true,
            }
        }
        if thir::held_dicts(&expr.kind).into_iter().any(unseen) {
            return true;
        }
        if !matches!(self.program.kind(expr.ty), TyKind::Fn { .. }) {
            return false;
        }
        if let ExprKind::Local(used) = &expr.kind {
            return !body
                .exprs
                .iter()
                .any(|e| matches!(&e.kind, ExprKind::LocalFn { local, .. } if local == used));
        }
        !matches!(
            &expr.kind,
            ExprKind::Closure { .. }
                | ExprKind::FnRef { .. }
                | ExprKind::LocalFn { .. }
                | ExprKind::SelfRef { .. }
                | ExprKind::Ctor { .. }
        )
    }

    /// Whether evaluating `kind` itself may panic, where nothing is proved of
    /// it. An `ensures` clause is assumed, as everywhere (D-2349).
    fn may_panic(&self, body: &Body, kind: &ExprKind) -> bool {
        let program = self.program;
        let ty = |id: ExprId| body.expr(id).map_or(Ty::ERROR, |e| e.ty);
        if self
            .built(body, kind)
            .into_iter()
            .any(|ctor| program.ctor_check(ctor).is_some())
        {
            return true;
        }
        if let ExprKind::Call { callee, .. }
        | ExprKind::Binary {
            imp: OpImpl::Call(callee),
            ..
        }
        | ExprKind::Neg {
            imp: OpImpl::Call(callee),
            ..
        } = kind
        {
            return match callee {
                Callee::Fn { def, .. } => self.program.asks(*def),
                Callee::Ctor { .. } => false,
                // [`Self::package`] walks the functions of the package.
                Callee::Iface { iface_fn, .. }
                    if self.of_pair && program.iface_requires_of(*iface_fn).is_none() =>
                {
                    false
                }
                Callee::Iface { .. } | Callee::Dyn { .. } | Callee::Value(_) | _ => true,
            };
        }
        if let ExprKind::FnRef { def, .. } = kind {
            // The value checks the clauses at each call (D-2950).
            return self.program.asks(*def);
        }
        if let ExprKind::Binary { op, lhs, rhs, .. } = kind {
            return self.operator_may_panic(*op, ty(*lhs), body.expr(*rhs).map(|e| &e.kind));
        }
        if let ExprKind::Neg { operand, .. } = kind {
            return self.overflows(ty(*operand));
        }
        if let ExprKind::Block { stmts, .. } = kind {
            return stmts
                .iter()
                .any(|s| matches!(s, Stmt::Assert { .. } | Stmt::LetAssert { .. }));
        }
        matches!(kind, ExprKind::Panic { .. })
            || matches!(kind, ExprKind::Refined { check, .. } if check.shape.checks_value())
    }

    /// [`Self::may_panic`] for the built-in operator `op` on values of `ty`,
    /// with `rhs` on its right.
    fn operator_may_panic(&self, op: BinOpKind, ty: Ty, rhs: Option<&ExprKind>) -> bool {
        // A positive literal is no zero, and a small one is a shift that every
        // width has.
        let literal = |to: std::ops::Range<i128>| matches!(rhs, Some(ExprKind::Lit(Lit::Int(n))) if to.contains(n));
        match op {
            BinOpKind::Eq | BinOpKind::Ne => {
                encode::reach(self.program, ty, &mut Vec::new()) != Reach::Never
            }
            BinOpKind::Div | BinOpKind::Rem => !is_float(ty) && !literal(1..i128::MAX),
            BinOpKind::Shl => !literal(0..8) || self.overflows(ty),
            BinOpKind::Shr => !literal(0..8),
            BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul => self.overflows(ty),
            BinOpKind::Or
            | BinOpKind::And
            | BinOpKind::BitOr
            | BinOpKind::BitXor
            | BinOpKind::BitAnd
            | BinOpKind::Lt
            | BinOpKind::Le
            | BinOpKind::Gt
            | BinOpKind::Ge => false,
        }
    }

    /// Whether arithmetic of `ty` may leave its range, which the first level
    /// says nothing of for an `Int`.
    fn overflows(&self, ty: Ty) -> bool {
        !is_float(ty) && (ty != Ty::INT || matches!(self.level, Level::Strict(_)))
    }
}

fn is_float(ty: Ty) -> bool {
    ty == Ty::FLOAT || ty == Ty::F32
}
