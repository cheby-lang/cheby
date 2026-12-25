//! What `cheby verify` writes in `cheby.proofs` (§13.14.6, D-2537): the
//! lines of what a run proved, and the file they go to.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use cheby_driver::proofs::{self, Hasher, Lines, PROOFS_FILE, Place};
use cheby_driver::{Error, VerifyPlan};
use cheby_iface::DefId;
use cheby_types::checks::{wrapper_calls, wrappers};
use cheby_types::thir::{self, Check};
use rustc_hash::{FxHashMap, FxHashSet};

use super::encode::{Condition, Inside, Kind, Obligation, Stated};
use super::program::Program;
use super::prove::Outcome;
use super::quiet::{Failed, Leans, Walk};

/// One function or check of a type, with what the run found of it.
#[derive(Debug)]
pub(crate) struct Proved<'p> {
    pub(crate) f: &'p thir::FnDef,
    /// The checks that the encoder reached.
    visited: FxHashSet<Check>,
    /// What each check evaluates that is written elsewhere.
    conditions: FxHashMap<Check, BTreeSet<Condition>>,
    obligations: Vec<Answer>,
    /// The verified items whose proofs stand behind these (D-3050).
    leans: Leans,
}

/// An obligation, and whether it is proved.
#[derive(Debug)]
struct Answer {
    kind: Kind,
    check: Option<Check>,
    inside: Vec<Inside>,
    proved: bool,
    /// Whether no check of the build finds what breaks it (D-3004).
    unchecked: bool,
}

impl<'p> Proved<'p> {
    /// What the run found of `f`: `stated` without its obligations, which
    /// `found` has.
    pub(crate) fn new<'o>(
        f: &'p thir::FnDef,
        stated: Stated,
        found: impl Iterator<Item = (&'o Obligation, &'o Outcome)>,
    ) -> Self {
        Self {
            f,
            visited: stated.visited,
            conditions: stated.conditions,
            leans: stated.leans,
            obligations: found
                .map(|(o, outcome)| Answer {
                    kind: o.kind,
                    check: o.check,
                    inside: o.inside.clone(),
                    proved: outcome.stands(),
                    unchecked: o.unchecked,
                })
                .collect(),
        }
    }

    /// Adds the function to `failed` when something that it states is not
    /// proved.
    fn fails(&self, failed: &mut Failed) {
        for found in self.obligations.iter().filter(|o| !o.proved) {
            failed.items.insert(self.f.def);
            if found.inside.contains(&Inside::Requires(None)) {
                failed.requires.insert(self.f.def);
            }
        }
    }

    /// Walks what the check `check` of the function evaluates.
    fn walk(&self, check: Check, walk: &mut Walk<'_, '_>) {
        if let Some(body) = self.f.body.as_ref() {
            let conditions = self.conditions.get(&check);
            walk.check(self.f.def, body, check, conditions.into_iter().flatten());
        }
    }

    /// Walks what every check of the function evaluates, and what its proofs
    /// lean on.
    pub(crate) fn walk_all(&self, walk: &mut Walk<'_, '_>) {
        let mut checks: Vec<Check> = self.visited.iter().copied().collect();
        checks.sort_unstable();
        for check in checks {
            self.walk(check, walk);
        }
        walk.lean(&self.leans);
    }

    /// Whether `check` is proved: the run reached it, and proved each of its
    /// obligations and each that evaluating its condition makes, since a
    /// build that leaves out the one leaves out the others (D-2963).
    fn holds(&self, check: Check) -> bool {
        let locals: Vec<Inside> = self
            .conditions
            .get(&check)
            .into_iter()
            .flatten()
            .filter_map(|condition| match condition {
                Condition::Local(local) => Some(Inside::Requires(Some(*local))),
                Condition::Alias(_) | Condition::Invariant(_) | Condition::Requires(_) => None,
            })
            .collect();
        self.visited.contains(&check)
            && self.obligations.iter().all(|o| {
                o.proved
                    || (o.check != Some(check)
                        && !o
                            .inside
                            .iter()
                            .any(|i| *i == Inside::Check(check) || locals.contains(i)))
            })
    }

    /// Whether another proof may read the function as a definition: it ends,
    /// and it keeps the rules of verified modules (D-2351).
    pub(crate) fn defines(&self) -> bool {
        self.obligations
            .iter()
            .all(|o| o.proved || !matches!(o.kind, Kind::Termination | Kind::Rule))
    }

    /// The words and numbers of what is proved of the function (D-2880).
    /// `quiet` says whether evaluating a check cannot panic.
    fn places(
        &self,
        program: &Program<'_>,
        quiet: &mut dyn FnMut(Check) -> bool,
    ) -> Vec<(&'static str, u32)> {
        let Some(body) = self.f.body.as_ref() else {
            return Vec::new();
        };
        // Every obligation holds under a precondition that cannot (D-2671).
        // And what nothing proves or checks, the rest was proved from
        // (D-3004).
        if self
            .obligations
            .iter()
            .any(|o| !o.proved && (o.kind == Kind::Satisfiable || o.unchecked))
        {
            return Vec::new();
        }
        let mut proved = |check: Check| self.holds(check) && quiet(check);
        let wrappers = wrappers(body);
        let param = |def: DefId, index: usize| {
            let (_, contract) = program.requires_of(def)?;
            let refined = contract.params.get(index)?.as_ref()?;
            Some(refined.shape.clone())
        };
        let mut numbers: BTreeMap<&'static str, u32> = BTreeMap::new();
        let mut number = |word: &'static str| {
            let n = numbers.entry(word).or_default();
            *n = n.saturating_add(1);
            *n
        };
        let mut out = Vec::new();
        for check in program.input.checks(self.f) {
            let n = number(check.word());
            let holds = match check {
                Check::WrapParam { .. } | Check::WrapLet(_) => wrappers
                    .iter()
                    .find(|w| w.check == check)
                    .and_then(|w| wrapper_calls(body, w, &param))
                    .is_some_and(|calls| calls.into_iter().all(|c| proved(Check::Requires(c)))),
                Check::Requires(_)
                | Check::Construction(_)
                | Check::Ensures { .. }
                | Check::Refined(_)
                | Check::Param { .. }
                | Check::Assert { .. }
                | Check::Pattern { .. } => proved(check),
            };
            if holds {
                out.push((check.word(), n));
            }
        }
        for Answer { kind, proved, .. } in &self.obligations {
            match kind {
                Kind::Panic
                | Kind::Division
                | Kind::Shift
                | Kind::Overflow
                | Kind::Equality
                | Kind::Termination => {
                    let n = number(kind.word());
                    if *proved {
                        out.push((kind.word(), n));
                    }
                }
                Kind::Precondition
                | Kind::Postcondition
                | Kind::Invariant
                | Kind::Assertion
                | Kind::Pattern
                | Kind::Rule
                | Kind::Satisfiable
                | Kind::Same => {}
            }
        }
        out
    }
}

/// The verified functions that the proofs of `proved` read as definitions
/// and that the run did not prove itself: whether they end decides whether
/// the proofs hold.
pub(crate) fn other_definitions(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &mut Hasher<'_>,
    proved: &[Proved<'_>],
) -> Result<BTreeSet<DefId>, Error> {
    let known: BTreeSet<DefId> = proved.iter().map(|p| p.f.def).collect();
    let mut out = BTreeSet::new();
    for p in proved {
        for def in definitions(program, plan, hasher, p)? {
            if !known.contains(&def) && plan.verified.contains(&program.module_path(def.module)) {
                out.insert(def);
            }
        }
    }
    Ok(out)
}

fn definitions(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &mut Hasher<'_>,
    p: &Proved<'_>,
) -> Result<Vec<DefId>, Error> {
    // The definitions are the same for every line of the function.
    let place = Place {
        module: program.module_path(p.f.def.module),
        item: program.short_name(p.f.def).to_owned(),
        word: "requires".to_owned(),
        number: 1,
    };
    let proof = hasher.proof(p.f.def.module, &place, plan.level, plan.target)?;
    Ok(proof
        .into_iter()
        .flat_map(|proof| proof.definitions)
        .filter_map(|(module, name)| program.function(module, &name))
        .collect())
}

/// What a run found of the functions that the lines rest on.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// The functions whose definitions do not end.
    pub(crate) unsound: BTreeSet<DefId>,
    pub(crate) failed: Failed,
    /// The functions for which a proved check stays, since its condition may
    /// panic there for all that is proved.
    pub(crate) loud: BTreeSet<DefId>,
}

impl Found {
    /// Adds what the run found of `proved`.
    pub(crate) fn add(&mut self, proved: &Proved<'_>) {
        if !proved.defines() {
            self.unsound.insert(proved.f.def);
        }
        proved.fails(&mut self.failed);
    }
}

/// The lines of `proved`, without those of a function that reads as a
/// definition one that does not end (D-2351), and of a check whose
/// evaluation may panic (D-2963). `walk` makes the walks over the conditions.
pub(crate) fn lines(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &mut Hasher<'_>,
    proved: &[Proved<'_>],
    found: &mut Found,
    walk: &Walk<'_, '_>,
) -> Result<Lines, Error> {
    let mut out = Lines::new();
    for p in proved {
        let places = p.places(program, &mut |check| {
            let mut walk = walk.fresh();
            p.walk(check, &mut walk);
            found.loud.extend(&walk.unverified);
            walk.is_quiet(&found.failed)
        });
        // What the proofs took from the calls of a clause is not proved
        // (D-3050).
        if !p.leans.hold(&found.failed) {
            continue;
        }
        // What its own recursion says of a function that may not end would be
        // proved from itself (D-2996).
        if places.is_empty()
            || found.unsound.contains(&p.f.def)
            || definitions(program, plan, hasher, p)?
                .iter()
                .any(|def| found.unsound.contains(def))
        {
            continue;
        }
        for (word, number) in places {
            let place = Place {
                module: program.module_path(p.f.def.module),
                item: program.short_name(p.f.def).to_owned(),
                word: word.to_owned(),
                number,
            };
            if let Some(proof) = hasher.proof(p.f.def.module, &place, plan.level, plan.target)? {
                out.insert(place, proof.hash);
            }
        }
    }
    Ok(out)
}

/// How the proof file at `root` would change.
#[derive(Debug)]
pub(crate) struct Change {
    /// The file's text now, `None` without a file.
    before: Option<String>,
    after: String,
    /// The lines that differ, as messages.
    pub(crate) differences: Vec<String>,
}

/// Compares the proof file at `root` with `new`, the lines of the modules
/// of `plan`: the lines of the other verified modules stay as they are, and
/// those of a module that is not verified go (D-2571).
pub(crate) fn change(
    root: &Path,
    plan: &VerifyPlan,
    new: Lines,
    pairs: super::pairs::Written,
) -> std::io::Result<Change> {
    let before = proofs::read(root)?;
    let old = proofs::parse(before.as_deref().unwrap_or_default());
    let mut lines = new;
    for (place, hash) in &old.lines {
        if plan.verified.contains(&place.module) && !plan.modules.contains(&place.module) {
            lines.insert(place.clone(), hash.clone());
        }
    }
    let mut met = pairs.lines;
    for pair in pairs.others {
        if let Some(hash) = old.pairs.get(&pair) {
            met.entry(pair).or_insert_with(|| hash.clone());
        }
    }
    let mut differences = compared(&old.lines, &lines);
    differences.extend(compared(&old.pairs, &met));
    for at in &old.malformed {
        differences.push(format!("line {} is not a proof", at.saturating_add(1)));
    }
    Ok(Change {
        before,
        after: proofs::format(&lines, &met),
        differences,
    })
}

/// How the lines `new` differ from `old`, as messages.
fn compared<K: Ord + std::fmt::Display>(
    old: &BTreeMap<K, String>,
    new: &BTreeMap<K, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let places: BTreeSet<&K> = old.keys().chain(new.keys()).collect();
    for place in places {
        match (old.get(place), new.get(place)) {
            (Some(_), None) => out.push(format!("`{place}` is not proved")),
            (None, Some(_)) => out.push(format!("`{place}` is proved and has no line")),
            (Some(a), Some(b)) if a != b => {
                out.push(format!("`{place}` was proved for other code"));
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
    }
    out
}

impl Change {
    /// Whether the file would change. A checkout with Windows line ends is
    /// the same file.
    pub(crate) fn changes(&self) -> bool {
        match &self.before {
            Some(before) => self.after.is_empty() || before.replace("\r\n", "\n") != self.after,
            None => !self.after.is_empty(),
        }
    }

    /// Writes the file, or removes it when nothing is proved.
    pub(crate) fn write(&self, root: &Path) -> std::io::Result<()> {
        let path = root.join(PROOFS_FILE);
        if !self.changes() {
            Ok(())
        } else if self.after.is_empty() {
            std::fs::remove_file(path)
        } else {
            std::fs::write(path, &self.after)
        }
    }

    /// The error of `--check`: which lines differ, the first ten of them.
    pub(crate) fn stale(&self) -> String {
        const SHOWN: usize = 10;
        let mut out = format!("`{PROOFS_FILE}` does not hold what `cheby verify` proves");
        for (i, difference) in self.differences.iter().take(SHOWN).enumerate() {
            out.push_str(if i == 0 { ": " } else { ", " });
            out.push_str(difference);
        }
        if let Some(more) = self.differences.len().checked_sub(SHOWN).filter(|n| *n > 0) {
            let _ = write!(out, " and {more} more");
        }
        out
    }
}
