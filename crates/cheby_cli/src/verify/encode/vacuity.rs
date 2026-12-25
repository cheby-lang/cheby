//! Whether a contract can hold at all (D-2671, D-3060): each place from which
//! the proofs after it take what a contract says states an obligation of
//! [`Kind::Satisfiable`]. Its query asks whether that contradicts itself, and
//! its second query whether what was known before it did already.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use cheby_diag::Span;
use cheby_iface::{DefId, ItemSig, ParamIdx, Refine, Ty};
use cheby_types::thir::{self, Contract};

use rustc_hash::FxHashSet;

use super::{
    Encoder, Fact, Facts, Kind, Level, Obligation, PRELUDE, Program, SortKind, Unsupported,
};

/// What was known before a contract was.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mark {
    pub(super) conditions: usize,
    pub(super) facts: usize,
}

/// What an obligation of [`Kind::Satisfiable`] has besides the others.
#[derive(Clone, Debug)]
pub(super) struct Start {
    /// `None` where nothing before the contract can be impossible.
    mark: Option<Mark>,
    /// What [`Vacuity::of`] is.
    of: Option<String>,
    because: BTreeSet<DefId>,
    /// What [`Vacuity::promise`] is.
    promise: Option<DefId>,
    /// How many obligations after it take what the contract says for granted.
    pub(super) covers: usize,
}

/// What tells an impossible contract from a place that no run reaches, and
/// from one that another item makes impossible.
#[derive(Clone, Debug)]
pub(crate) struct Vacuity {
    /// The query of what was known before. When it has the answer `unsat`
    /// too, no run gets there, and the contract is not to blame (D-3060).
    pub(crate) before: Option<String>,
    /// Whose contract it is, but for that of the obligation's function.
    pub(crate) of: Option<String>,
    /// The checks of the types and the refined aliases that the contract
    /// takes: when no value meets one of them, that is the error (D-3062).
    pub(crate) because: BTreeSet<DefId>,
    /// The function whose promise a call takes for granted here. Where some
    /// arguments let it keep that promise, the call is at fault and not the
    /// contract (D-3095).
    pub(crate) promise: Option<DefId>,
    /// How many of the function's obligations after this one say nothing when
    /// the contract cannot hold.
    pub(crate) covers: usize,
}

impl Start {
    /// The obligation's part that `text`, the query up to its declarations,
    /// `facts` and the conditions `path` give.
    pub(super) fn vacuity(self, text: &str, facts: &[Fact], path: &[super::Cond]) -> Vacuity {
        let before = self.mark.map(|mark| {
            let mut text = text.to_owned();
            let path = path.get(..mark.conditions).unwrap_or(path);
            let known: FxHashSet<&str> = path.iter().map(|c| c.holds.as_str()).collect();
            let proved = facts.iter().take(mark.facts);
            for fact in proved.filter(|f| f.promise.is_none()) {
                let _ = writeln!(text, "(assert {})", fact.on(&known));
            }
            for cond in path {
                let _ = writeln!(text, "(assert {})", cond.holds);
            }
            text.push_str("(check-sat)\n");
            text
        });
        Vacuity {
            before,
            of: self.of,
            because: self.because,
            promise: self.promise,
            covers: self.covers,
        }
    }
}

/// The question whether any call of `def` can return with what its contract
/// promises: `None` when it cannot be stated.
pub(crate) fn returns<'p>(
    program: &'p Program<'p>,
    facts: &'p Facts,
    level: Level,
    def: DefId,
    span: Span,
) -> Option<Obligation> {
    let mut encoder = Encoder::new(program, facts, level, def);
    encoder.some_call_returns(def, span).ok()?;
    encoder.finish().obligations.pop()
}

/// The line that marks a query whose good answer is `sat`, for who reads it.
pub(super) const ASKS: &str = "; whether a contract can hold\n";

/// The start of every query: the options and the prelude.
pub(super) fn options() -> String {
    let mut text = String::new();
    let _ = writeln!(text, "(set-option :random-seed 0)");
    let _ = writeln!(text, "(set-option :smt.random_seed 0)");
    let _ = writeln!(text, "(set-option :rlimit {})", super::RLIMIT);
    // Z3's nlsat does not count its steps, so it could prove on a
    // fast machine what a slow one stops: nonlinear arithmetic is
    // left to the linearization that counts them (D-2879).
    let _ = writeln!(text, "(set-option :smt.arith.nl.nra false)");
    let _ = writeln!(text, "(set-option :produce-models true)");
    text.push_str(PRELUDE);
    text
}

/// What the parameters of a function take, for the message.
fn asks(contract: &Contract) -> Option<&'static str> {
    let refined = contract
        .params
        .iter()
        .flatten()
        .any(|r| r.shape.checks_value());
    match (contract.requires.is_empty(), refined) {
        (false, false) => Some("the `requires` clauses of"),
        (false, true) => Some("the `requires` clauses and the refined parameters of"),
        (true, true) => Some("the refined parameters of"),
        (true, false) => None,
    }
}

impl Encoder<'_> {
    /// What is known at the current point.
    pub(super) fn mark(&self) -> Mark {
        Mark {
            conditions: self.pc.len(),
            facts: self.facts.len(),
        }
    }

    /// States that what a contract says at `span` can hold, after `mark`.
    /// Returns the place of the obligation.
    fn can_hold(
        &mut self,
        mark: Option<Mark>,
        of: Option<String>,
        because: BTreeSet<DefId>,
        span: Span,
        message: String,
        label: &str,
    ) -> Option<usize> {
        // The contracts that a body of std meets are std's own.
        if self.def_depth > 0 || self.inlined.is_some() {
            return None;
        }
        let at = self.pending.len();
        let goal = Ok("false".to_owned());
        self.obligation(Kind::Satisfiable, goal, span, message, label.to_owned());
        let stated = self.pending.get_mut(at)?;
        stated.start = Some(Start {
            mark,
            of,
            because,
            promise: None,
            covers: 0,
        });
        Some(at)
    }

    /// States that arguments can meet `contract`, that of `name`, whose
    /// parameters have the types `params`. `mark` is what was known before it,
    /// where a run may not get there at all.
    pub(super) fn arguments_exist(
        &mut self,
        name: &str,
        contract: Option<&Contract>,
        params: &[Ty],
        mark: Option<Mark>,
        span: Span,
    ) -> Option<usize> {
        let mut because = BTreeSet::new();
        let mut seen = Vec::new();
        for &ty in params {
            self.checks_of(ty, &mut seen, &mut because);
        }
        let what = contract.and_then(asks);
        if what.is_none() && because.is_empty() {
            return None;
        }
        for refined in contract.into_iter().flat_map(|c| c.params.iter().flatten()) {
            because.extend(refined.checks.iter().copied());
        }
        let what = what.unwrap_or("the types of the parameters of");
        self.can_hold(
            mark,
            mark.map(|_| name.to_owned()),
            because,
            span,
            format!("{what} `{name}` cannot all hold"),
            "no call can meet what this function asks for",
        )
    }

    /// Ends the body whose obligations take for granted what the obligation
    /// `at` asks about.
    pub(super) fn covered(&mut self, at: Option<usize>) {
        let end = self.pending.len();
        if let Some(at) = at
            && let Some(start) = self.pending.get_mut(at).and_then(|p| p.start.as_mut())
        {
            start.covers = end.saturating_sub(at).saturating_sub(1);
        }
    }

    /// States that a value can meet the condition that `f` checks, that of a
    /// refined alias or of a type.
    pub(super) fn value_exists(&mut self, f: &thir::FnDef, contract: &Contract) {
        let mut because = BTreeSet::new();
        for field in &contract.fields {
            because.extend(field.refined.checks.iter().copied());
        }
        let program = self.program;
        let (of, message) = match &f.check_of {
            Some(thir::CheckOf::Refinement(alias)) => {
                if let Some(ItemSig::Alias(def)) = program.item(*alias).map(|i| &i.sig)
                    && let Some(shape) = &def.shape
                {
                    self.aliases(shape, &mut because);
                }
                let message = format!(
                    "no value can meet the condition of `{}`",
                    program.short_name(*alias)
                );
                (program.path(*alias), message)
            }
            Some(thir::CheckOf::Invariant(ctors)) => {
                let ty = ctors.first().and_then(|&ctor| {
                    let parent = program.item(ctor)?.parent?;
                    Some(DefId::new(ctor.module, parent))
                });
                let Some(ty) = ty else { return };
                let message = format!(
                    "no value of `{}` can meet its invariant and the refined types of its fields",
                    program.short_name(ty)
                );
                (program.path(ty), message)
            }
            Some(
                thir::CheckOf::Requires(_)
                | thir::CheckOf::Checked(_)
                | thir::CheckOf::Interface { .. },
            )
            | None => return,
        };
        self.can_hold(
            None,
            Some(of),
            because,
            f.span,
            message,
            "this holds of nothing",
        );
    }

    /// States that a call of `def`, whose contract nothing proves, can return
    /// after `mark` with what the contract promises, which are the facts after
    /// `known`, and with a value of the type `ret` (D-3064).
    pub(super) fn promise_exists(
        &mut self,
        mark: Mark,
        known: Mark,
        def: DefId,
        ret: Ty,
        span: Span,
    ) {
        // In a condition the promise of such a call is no fact (D-3050).
        if self.clause.is_some() {
            return;
        }
        // What std returns is made of values that the program has.
        let mut because = BTreeSet::new();
        if !self.program.is_std(def) {
            self.checks_of(ret, &mut Vec::new(), &mut because);
        }
        if because.is_empty() && self.mark().facts == known.facts {
            return;
        }
        let name = self.program.short_name(def);
        let at = self.can_hold(
            Some(mark),
            Some(self.program.path(def)),
            because,
            span,
            format!("what `{name}` promises cannot hold here"),
            "with this promise, everything after the call would be proved",
        );
        if let Some(at) = at
            && let Some(start) = self.pending.get_mut(at).and_then(|p| p.start.as_mut())
        {
            start.promise = Some(def);
        }
    }

    /// States that some call of `def`, a function or one of an interface, can
    /// return with what the contract promises.
    fn some_call_returns(&mut self, def: DefId, span: Span) -> Result<(), Unsupported> {
        let program = self.program;
        let unknown = || Unsupported("a function without a signature".to_owned());
        let (params, ret, ty_args) = if let Some(sig) = program.iface_fn_sig(def) {
            let params: Vec<Ty> = sig.params.iter().map(|p| p.ty).collect();
            (
                params,
                sig.ret,
                vec![program.types().param(ParamIdx::from_u32(0))],
            )
        } else {
            let sig = program.fn_sig(def).ok_or_else(unknown)?;
            let mut ty_args = Vec::with_capacity(sig.generics.params.len());
            for (param, generic) in sig.generics.params.iter_enumerated() {
                self.sorts.name_param(param, program.text(generic.name));
                ty_args.push(program.types().param(param));
            }
            (sig.params.iter().map(|p| p.ty).collect(), sig.ret, ty_args)
        };
        let mut args = Vec::with_capacity(params.len());
        for &ty in &params {
            args.push((self.constant("any", ty)?, ty));
        }
        let terms: Vec<String> = args.iter().map(|(term, _)| term.clone()).collect();
        let result = self.constant("result", ret)?;
        if program.iface_fn_sig(def).is_some() {
            let self_ty = ty_args.first().copied().unwrap_or(Ty::ERROR);
            self.interface_ensures(def, self_ty, &args, &result, ret);
        } else {
            if let Ok(domain) = self.domain(def, &terms, &ty_args, &params) {
                self.fact(&domain);
            }
            self.assume_ensures(def, &ty_args, &terms, &result, ret);
        }
        let none = BTreeSet::new();
        self.can_hold(None, None, none, span, String::new(), "");
        Ok(())
    }

    /// The checks of the refined aliases that `shape` names.
    fn aliases(&self, shape: &Refine, out: &mut BTreeSet<DefId>) {
        if let Refine::Check { alias, inner } = shape {
            out.extend(self.program.alias_check_fn(*alias).map(|f| f.def));
            if let Some(inner) = inner {
                self.aliases(inner, out);
            }
        }
    }

    /// The checks of the constructions that a value of `ty` may hold.
    fn checks_of(&mut self, ty: Ty, seen: &mut Vec<Ty>, out: &mut BTreeSet<DefId>) {
        if seen.contains(&ty) {
            return;
        }
        seen.push(ty);
        let Ok(SortKind::Adt(ctors)) = self.sorts.kind(ty) else {
            return;
        };
        let parts: Vec<(Option<DefId>, Vec<Ty>)> = ctors
            .iter()
            .map(|c| (c.def, c.fields.iter().map(|f| f.ty).collect()))
            .collect();
        for (ctor, fields) in parts {
            out.extend(
                ctor.and_then(|ctor| self.program.ctor_check_fn(ctor))
                    .map(|f| f.def),
            );
            for field in fields {
                self.checks_of(field, seen, out);
            }
        }
    }
}
