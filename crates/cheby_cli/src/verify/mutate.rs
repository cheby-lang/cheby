//! `cheby verify --mutate` (D-2672, D-3065): one fault at a time in the body of
//! each proved function that promises something of its result. A changed body
//! that still proves shows a contract that says less than the function means.
//!
//! The faults are planted in the checked tree in memory, so nothing is built,
//! and nothing of a changed body reaches the cache or a proof file (D-3069).

mod faults;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};

use cheby_diag::{Diagnostic, codes};
use cheby_iface::{DefId, ModuleId};
use cheby_types::thir::FnDef;
use rustc_hash::FxHashSet;

use self::faults::Fault;
use super::definitions::{self, Solver};
use super::encode::{self, Facts, Kind, Stated};
use super::pairs::{Found, Used};
use super::program::Program;
use super::prove::{self, Asked, Outcome, Value};
use super::std_models;

/// How many faults one function gets: more of them are spread evenly over its
/// body, and the report says how many were left out (D-3068).
const LIMIT: usize = 64;

/// A proved run, whose bodies are changed.
pub(crate) struct Run<'a, 'p> {
    pub(crate) program: &'a Program<'p>,
    pub(crate) facts: &'a Facts,
    pub(crate) solver: Solver<'a>,
    /// What [`Facts::new`] takes.
    pub(crate) verified: &'a [ModuleId],
    pub(crate) on_self: &'a [DefId],
    /// The pairs that the run proved itself.
    pub(crate) pairs: Vec<&'a Used>,
}

/// What became of one changed body.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Verdict {
    /// Something of it is not proved.
    Found,
    /// It means the same as the original.
    Same,
    /// It is proved, and may be another function.
    Survives(Meaning),
}

/// How a changed body that is proved differs from the original.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meaning {
    /// It gives another result with these values.
    Differs(Vec<Value>),
    /// It gives the same results, but nothing shows that it still ends.
    IfItEnds,
    Unknown,
}

/// What the changes of a run found.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) survivors: Vec<Diagnostic>,
    pub(crate) text: String,
}

/// A function whose body is changed.
struct Subject<'a, 'p> {
    f: &'p FnDef,
    /// Whether its own contract promises something.
    own: bool,
    /// The proved pairs whose interface promises something of it.
    pairs: Vec<&'a Used>,
    facts: Facts,
    /// The queries of the unchanged body, which are proved.
    known: FxHashSet<String>,
    /// Whether nothing shows that its recursion ends.
    endless: bool,
    faults: Vec<Fault>,
    left_out: usize,
}

/// The functions of `obligations` that state something that is not proved.
pub(crate) fn unproved(
    obligations: &[encode::Obligation],
    outcomes: &[Outcome],
) -> BTreeSet<DefId> {
    let found = obligations.iter().zip(outcomes);
    found
        .filter(|(_, outcome)| !outcome.stands())
        .map(|(o, _)| o.function)
        .collect()
}

/// The pairs of `met` whose changed functions a run may try.
pub(crate) fn proved_pairs(met: &[(Used, Found)]) -> Vec<&Used> {
    met.iter()
        .filter(|(pair, found)| pair.selected && found.is_own_proof())
        .map(|(pair, _)| pair)
        .collect()
}

impl<'a, 'p> Run<'a, 'p> {
    /// Changes the bodies of `proved`, functions whose own obligations are all
    /// proved, and of the functions of the pairs. `of` names what is verified.
    pub(crate) fn report(&self, proved: &[&'p FnDef], of: &str) -> Report {
        let mut subjects = Vec::new();
        let (mut silent, mut modelled) = (Vec::new(), Vec::new());
        for f in self.functions(proved) {
            // No change of a body that no proof reads can be found.
            if !self.facts.is_verified(f.def.module)
                && std_models::replaces_body(&self.program.path(f.def))
            {
                modelled.push(format!("`{}`", self.program.path(f.def)));
                continue;
            }
            let own = proved.iter().any(|p| p.def == f.def);
            match self.subject(f, own && self.program.promises(f.def)) {
                Some(subject) => subjects.push(subject),
                // What a contract calls is a part of what it says.
                None if own && !self.facts.serves_contracts(f.def) => {
                    silent.push(format!("`{}`", self.program.path(f.def)));
                }
                None => {}
            }
        }
        let work: Vec<(&Subject<'a, 'p>, &Fault)> = subjects
            .iter()
            .flat_map(|s| s.faults.iter().map(move |fault| (s, fault)))
            .collect();
        let verdicts = in_parallel(self.solver.jobs, &work, |&(subject, fault)| {
            self.verdict(subject, fault)
        });
        let count = |wanted: fn(&Verdict) -> bool| verdicts.iter().filter(|v| wanted(v)).count();
        let mut report = Report::default();
        for ((subject, fault), verdict) in work.iter().zip(&verdicts) {
            if let Verdict::Survives(meaning) = verdict {
                report
                    .survivors
                    .push(self.survivor(subject, fault, meaning));
            }
        }
        let changed = subjects.iter().filter(|s| !s.faults.is_empty()).count();
        report.text = format!(
            "mutate {of}: {} in {}: {} not proved, {} still proved, {} the same function\n",
            counted(work.len(), "change"),
            counted(changed, "function"),
            count(|v| *v == Verdict::Found),
            count(|v| matches!(v, Verdict::Survives(_))),
            count(|v| *v == Verdict::Same),
        );
        for (why, names) in [
            ("no contract promises anything of the result", silent),
            ("the proofs read the prover's model of it", modelled),
        ] {
            if !names.is_empty() {
                let _ = writeln!(
                    report.text,
                    "not changed, since {why}: {}",
                    names.join(", ")
                );
            }
        }
        for s in subjects.iter().filter(|s| s.left_out > 0) {
            let _ = writeln!(
                report.text,
                "not tried: {} of `{}`, past the limit of {LIMIT} for one function",
                counted(s.left_out, "more change"),
                self.program.path(s.f.def),
            );
        }
        report
    }

    /// The functions of `proved` and of the pairs, by their paths.
    fn functions(&self, proved: &[&'p FnDef]) -> Vec<&'p FnDef> {
        let mut out: Vec<&'p FnDef> = proved.to_vec();
        for def in self.pairs.iter().flat_map(|p| p.promised(self.program)) {
            // A proof reads the contract alone of a function outside the
            // verified modules, and the body of each one of std.
            let is_read = self.program.is_whole_std() || self.facts.is_verified(def.module);
            if let Some(f) = self.program.fn_def(def).filter(|_| is_read)
                && !out.iter().any(|known| known.def == def)
            {
                out.push(f);
            }
        }
        out.retain(|f| f.body.is_some() && self.program.short_name(f.def) != "main");
        out.sort_by_key(|f| (self.program.path(f.def), f.def));
        out
    }

    /// What is changed of `f`, or `None` when nothing promises anything of its
    /// result.
    fn subject(&self, f: &'p FnDef, own: bool) -> Option<Subject<'a, 'p>> {
        let pairs: Vec<&'a Used> = self
            .pairs
            .iter()
            .copied()
            .filter(|p| p.promised(self.program).contains(&f.def))
            .collect();
        if !own && pairs.is_empty() {
            return None;
        }
        // The proof of a pair cannot rest on what the pair says of the body
        // that was not changed.
        let mut alone = self.facts.clone();
        for pair in &pairs {
            alone.pairs.remove(&pair.key());
        }
        let (facts, known) = [alone, self.facts.clone()].into_iter().find_map(|facts| {
            let stated = state(self.program, &facts, self.solver, f, own, &pairs);
            let known = self.proved(&stated)?;
            Some((facts, known))
        })?;
        let ends = |(_, c): (_, &cheby_types::thir::Contract)| c.decreases.is_some();
        let endless = self.facts.is_recursive(self.program, f.def)
            && !self.facts.ends_by_shape(f.def)
            && !self.program.requires_of(f.def).is_some_and(ends);
        let mut faults = faults::of(self.program, f);
        let all = faults.len();
        if all > LIMIT {
            let kept: BTreeSet<usize> = (0..LIMIT).map(|i| i.saturating_mul(all) / LIMIT).collect();
            let mut at = 0_usize;
            faults.retain(|_| {
                at = at.saturating_add(1);
                kept.contains(&at.saturating_sub(1))
            });
        }
        Some(Subject {
            f,
            own,
            pairs,
            facts,
            known,
            endless,
            left_out: all.saturating_sub(faults.len()),
            faults,
        })
    }

    /// The queries of `stated`, when all of them are proved.
    fn proved(&self, stated: &[Stated]) -> Option<FxHashSet<String>> {
        let mut known = FxHashSet::default();
        for one in stated {
            let outcomes = prove::run(
                self.solver.asked,
                &one.obligations,
                &one.views,
                self.solver.jobs,
            );
            if !one.encoded || !outcomes.iter().all(Outcome::stands) {
                return None;
            }
            known.extend(one.obligations.iter().filter_map(|o| o.query.clone().ok()));
        }
        Some(known)
    }

    /// Proves the body of `subject` with `fault`, up to the first obligation
    /// that is not proved.
    fn verdict(&self, subject: &Subject<'a, 'p>, fault: &Fault) -> Verdict {
        let Some((changed, _)) = fault.plant(subject.f, false) else {
            return Verdict::Found;
        };
        let program = self.program.with(&changed);
        let solver = Solver {
            asked: Asked {
                writes: false,
                ..self.solver.asked
            },
            jobs: 1,
            ..self.solver
        };
        let mut facts = subject.facts.clone();
        // Whether a recursion ends, and by what, may be another matter now.
        if self.facts.is_recursive(self.program, changed.def) {
            facts = Facts::new(&program, self.verified, self.on_self);
            definitions::settle(&program, &mut facts, solver);
            facts.pairs.clone_from(&subject.facts.pairs);
            if self.facts.ends_by_shape(changed.def) && !facts.ends_by_shape(changed.def) {
                return Verdict::Found;
            }
        }
        for stated in state(
            &program,
            &facts,
            solver,
            &changed,
            subject.own,
            &subject.pairs,
        ) {
            let is_known = |o: &encode::Obligation| matches!(&o.query, Ok(query) if o.kind != Kind::Rule && subject.known.contains(query));
            if !stated.encoded
                || stated
                    .obligations
                    .iter()
                    .any(|o| !is_known(o) && !prove::stands(solver.asked, o))
            {
                return Verdict::Found;
            }
        }
        self.meaning(subject, fault, solver.asked)
    }

    /// Whether a changed body that is proved is another function at all.
    fn meaning(&self, subject: &Subject<'a, 'p>, fault: &Fault, asked: Asked<'_>) -> Verdict {
        let Some((both, other)) = fault.plant(subject.f, true) else {
            return Verdict::Survives(Meaning::Unknown);
        };
        let level = self.solver.level;
        let same = encode::same(
            self.program,
            &subject.facts,
            level,
            &both,
            fault.target,
            other,
        );
        let all = |asks: &[encode::Obligation]| {
            !asks.is_empty() && asks.iter().all(|o| prove::stands(asked, o))
        };
        // Equal values are not all where another call may do something else,
        // or never return.
        let is_logical = self.program.is_logical(subject.f.def);
        if (!fault.calls || is_logical && !subject.endless) && all(&same.here) {
            return Verdict::Same;
        }
        if is_logical && all(&same.result) {
            return if subject.endless {
                Verdict::Survives(Meaning::IfItEnds)
            } else {
                Verdict::Same
            };
        }
        let differs =
            same.result
                .iter()
                .find_map(|o| match prove::outcome(asked, o, &same.views) {
                    Outcome::Disproved(values) => Some(values),
                    Outcome::Proved
                    | Outcome::Unknown(_)
                    | Outcome::Rule
                    | Outcome::Undecided
                    | Outcome::Skipped => None,
                });
        Verdict::Survives(differs.map_or(Meaning::Unknown, Meaning::Differs))
    }

    /// The error for a changed body of `subject` that is still proved.
    fn survivor(&self, subject: &Subject<'a, 'p>, fault: &Fault, meaning: &Meaning) -> Diagnostic {
        let path = self.program.path(subject.f.def);
        let mut found = Diagnostic::new(
            codes::STILL_PROVED,
            format!("`{path}` is still proved with a change of its body"),
        )
        .with_primary(fault.at, &fault.label)
        .with_note(fault.diff(self.program));
        let ends = "the function has no `decreases` clause, so a body whose recursion never ends is \
                    proved too";
        let says = match meaning {
            Meaning::Differs(values) => {
                let with = prove::shown(values);
                format!("the changed body gives another result with {with}")
            }
            Meaning::IfItEnds => format!("it gives the same results where it ends: {ends}"),
            Meaning::Unknown => {
                "the solver cannot tell whether the changed body does something else".to_owned()
            }
        };
        found = found.with_note(says);
        if *meaning == Meaning::IfItEnds {
            let name = self.program.short_name(subject.f.def);
            return found.with_help(format!("give `{name}` a `decreases` clause"));
        }
        if subject.endless {
            found = found.with_note(ends);
        }
        let of = if subject.own {
            format!(
                "the `ensures` clauses of `{}`",
                self.program.short_name(subject.f.def)
            )
        } else {
            let names: BTreeSet<String> = subject
                .pairs
                .iter()
                .map(|pair| format!("`{}`", self.program.path(pair.key().0)))
                .collect();
            let names: Vec<String> = names.into_iter().collect();
            format!("the contract of {}", names.join(" and "))
        };
        found.with_help(format!("say in {of} what the change breaks"))
    }
}

/// The obligations of `f`, those of its own contract with `own`, and those of
/// `pairs`.
fn state(
    program: &Program<'_>,
    facts: &Facts,
    solver: Solver<'_>,
    f: &FnDef,
    own: bool,
    pairs: &[&Used],
) -> Vec<Stated> {
    let mut out = Vec::new();
    if own {
        out.push(encode::obligations(program, facts, solver.level, f, false));
    }
    for pair in pairs {
        out.extend(pair.stated(program, facts, solver.level));
    }
    // What breaks a clause is the likeliest to be found, and fast.
    for stated in &mut out {
        stated
            .obligations
            .sort_by_key(|o| o.kind != Kind::Postcondition);
    }
    out
}

/// `n` and `what`, in the plural when it is not one.
fn counted(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

/// What `f` gives for each of `work`, in its order, with `jobs` at a time.
fn in_parallel<T: Sync, R: Send>(jobs: usize, work: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut found: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..jobs.clamp(1, work.len().max(1)))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(one) = work.get(at) else {
                            break;
                        };
                        done.push((at, f(one)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
            .collect()
    });
    found.sort_by_key(|&(at, _)| at);
    found.into_iter().map(|(_, one)| one).collect()
}
