//! What a run makes of a contract that cannot hold (D-2671, D-3060): it is the
//! error, and nothing that takes it for granted is proved.

use std::collections::BTreeSet;

use cheby_iface::DefId;
use rustc_hash::FxHashMap;

use super::definitions::Solver;
use super::encode::{Facts, Kind, Obligation, returns};
use super::program::Program;
use super::prove::{self, Outcome};
use super::quiet::Leans;

/// Skips the obligations that would hold because a contract cannot, and the
/// errors of the contracts that take a type or a refined alias which no value
/// meets: that is reported where it is declared (D-3062).
pub(crate) fn settle(obligations: &[Obligation], outcomes: &mut [Outcome]) {
    let impossible: BTreeSet<DefId> = obligations
        .iter()
        .zip(outcomes.iter())
        .filter(|(o, outcome)| o.kind == Kind::Satisfiable && **outcome == Outcome::Rule)
        .map(|(o, _)| o.function)
        .collect();
    for (at, obligation) in obligations.iter().enumerate() {
        let Some(vacuity) = &obligation.vacuity else {
            continue;
        };
        if outcomes.get(at) != Some(&Outcome::Rule) {
            continue;
        }
        let elsewhere = vacuity
            .because
            .iter()
            .any(|check| *check != obligation.function && impossible.contains(check));
        let from = if elsewhere { at } else { at.saturating_add(1) };
        let covered = at.saturating_add(vacuity.covers);
        for outcome in outcomes.get_mut(from..=covered).into_iter().flatten() {
            *outcome = Outcome::Skipped;
        }
    }
}

/// Skips the errors of the contracts that only a promise makes impossible which
/// is not proved: the error is there (D-3061). `leans` has the items that the
/// proofs of each function take promises from.
pub(crate) fn settle_promises(
    obligations: &[Obligation],
    outcomes: &mut [Outcome],
    leans: &FxHashMap<DefId, Leans>,
) {
    let wrong: BTreeSet<DefId> = obligations
        .iter()
        .zip(outcomes.iter())
        .filter(|(o, outcome)| {
            o.kind != Kind::Satisfiable
                && match outcome {
                    Outcome::Disproved(_) | Outcome::Unknown(_) | Outcome::Rule => true,
                    Outcome::Proved | Outcome::Undecided | Outcome::Skipped => false,
                }
        })
        .map(|(o, _)| o.function)
        .collect();
    for (obligation, outcome) in obligations.iter().zip(outcomes) {
        if obligation.kind == Kind::Satisfiable
            && *outcome == Outcome::Rule
            && leans
                .get(&obligation.function)
                .is_some_and(|leans| !leans.items.is_disjoint(&wrong))
        {
            *outcome = Outcome::Skipped;
        }
    }
}

/// Turns the errors of the calls that cannot return into what they are: a
/// promise that other arguments let the callee keep contradicts nothing, and
/// what is wrong is the call (D-3095). A run of it panics, in the callee or at
/// the check of the promise.
pub(crate) fn settle_calls(
    program: &Program<'_>,
    facts: &Facts,
    solver: Solver<'_>,
    obligations: &mut [Obligation],
    outcomes: &mut [Outcome],
) {
    let mut judged: FxHashMap<DefId, bool> = FxHashMap::default();
    for (obligation, outcome) in obligations.iter_mut().zip(outcomes) {
        let promise = obligation.vacuity.as_ref().and_then(|v| v.promise);
        let Some(def) = promise.filter(|_| *outcome == Outcome::Rule) else {
            continue;
        };
        let never = *judged.entry(def).or_insert_with(|| {
            returns(program, facts, solver.level, def, obligation.span).is_some_and(|any| {
                prove::outcome(solver.asked, &any, &FxHashMap::default()) == Outcome::Rule
            })
        });
        if never {
            continue;
        }
        let name = program.short_name(def);
        obligation.message = format!(
            "the call of `{name}` cannot return here: what it promises is false for these arguments"
        );
        obligation.label = String::from("this call panics, or the check of its promise does");
        // The place may be out of reach for a reason that the prover does not
        // know, so this is no disproof.
        *outcome = Outcome::Unknown(
            "everything follows from a call that cannot return, so no proof rests on it".to_owned(),
        );
    }
}
