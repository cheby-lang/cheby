//! Which recursive functions the prover's logic reads as definitions
//! (§13.14.4, D-2351, D-2961).
//!
//! An equation such as `f(n) = f(n) + 1` contradicts every fact, so the logic
//! holds the body of a recursive function with a measure only once its
//! recursion is proved to end. Until then the function is an unknown function
//! of its arguments, also in the proof that it ends, whatever brings it in
//! there: a clause, an invariant, the condition of a refined alias, a
//! constant or the measure. What was settled before may be read, so each
//! function rests on those settled earlier and never on itself.
//!
//! A definition is a closed term, which knows nothing of the checks and the
//! contracts that a run passes on its way to a call. So the measure must
//! shrink without them, or the function must be one that every run gets
//! through: what it states is proved, and so is what every function that it
//! calls states.

use cheby_iface::DefId;
use cheby_types::thir::{Callee, ExprKind, OpImpl};

use super::encode::{self, Ends, Facts, Kind, Level, Obligation, Stated};
use super::program::Program;
use super::prove::{self, Asked, Outcome};

/// What asks the solver.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Solver<'a> {
    pub(crate) level: Level,
    pub(crate) asked: Asked<'a>,
    pub(crate) jobs: usize,
}

impl Solver<'_> {
    /// Whether every one of `obligations` is proved.
    fn proves(self, obligations: &[Obligation], stated: &Stated) -> bool {
        prove::run(self.asked, obligations, &stated.views, self.jobs)
            .iter()
            .all(|outcome| *outcome == Outcome::Proved)
    }
}

/// Settles which functions of the verified modules `facts` lets the logic
/// read as definitions.
pub(crate) fn settle(program: &Program<'_>, facts: &mut Facts, solver: Solver<'_>) {
    let mut left = facts.measured(program);
    while !left.is_empty() {
        let found: Vec<(DefId, Ends)> = left
            .iter()
            .filter_map(|&def| ends(program, facts, solver, def).map(|ends| (def, ends)))
            .collect();
        if found.is_empty() {
            break;
        }
        for &(def, ends) in &found {
            facts.define(def, ends);
        }
        left.retain(|def| found.iter().all(|(settled, _)| settled != def));
    }
}

/// Why the recursion of `def` ends, by the definitions settled so far.
fn ends(program: &Program<'_>, facts: &Facts, solver: Solver<'_>, def: DefId) -> Option<Ends> {
    let stated = encode::obligations(program, facts, solver.level, program.fn_def(def)?, false);
    if !stated.encoded {
        return None;
    }
    let calls = || {
        stated
            .obligations
            .iter()
            .filter(|o| o.kind == Kind::Termination)
    };
    let alone: Vec<Obligation> = calls()
        .filter_map(|o| {
            Some(Obligation {
                query: Ok(o.alone.clone()?),
                confirm: None,
                promised: None,
                ..o.clone()
            })
        })
        .collect();
    if alone.len() == calls().count() && solver.proves(&alone, &stated) {
        return Some(Ends::Always);
    }
    runs_through(program, facts, solver, def).then_some(Ends::Runs)
}

/// Whether every run of `def` within its precondition gives a value: nothing
/// that it or a function it calls states is left unproved, its overflow of
/// sized integers included (D-3000), and each of them is one whose calls the
/// prover sees.
fn runs_through(program: &Program<'_>, facts: &Facts, solver: Solver<'_>, def: DefId) -> bool {
    let mut seen: Vec<DefId> = Vec::new();
    let mut work = vec![def];
    while let Some(def) = work.pop() {
        if seen.contains(&def) {
            continue;
        }
        seen.push(def);
        if program.is_std(def) && !facts.is_verified(def.module) {
            if encode::may_panic_unsaid(program, def) {
                return false;
            }
            continue;
        }
        let Some(f) = program.fn_def(def) else {
            return false;
        };
        let Some(body) = f.body.as_ref() else {
            return false;
        };
        // What is no definition of the logic is not in the hash of the lines
        // that rest on this answer.
        if !facts.is_verified(def.module)
            || !facts.compares(program, def)
            || !program.is_logical(def)
        {
            return false;
        }
        for expr in &body.exprs {
            let hidden = if let ExprKind::Call { callee, .. }
            | ExprKind::Binary {
                imp: OpImpl::Call(callee),
                ..
            }
            | ExprKind::Neg {
                imp: OpImpl::Call(callee),
                ..
            } = &expr.kind
            {
                !matches!(callee, Callee::Fn { .. } | Callee::Ctor { .. })
            } else {
                matches!(expr.kind, ExprKind::LocalFn { .. })
            };
            if hidden || !encode::given_fns(&expr.kind).is_empty() {
                return false;
            }
            work.extend(encode::named(&expr.kind));
        }
        let stated = encode::obligations(program, facts, solver.level, f, true);
        if !stated.encoded || !solver.proves(&stated.obligations, &stated) {
            return false;
        }
    }
    true
}
