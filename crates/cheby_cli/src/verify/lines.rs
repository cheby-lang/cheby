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
use rustc_hash::FxHashSet;

use super::encode::{Kind, Obligation};
use super::program::Program;
use super::prove::Outcome;

/// One function or check of a type, with what the run found of it.
#[derive(Debug)]
pub(crate) struct Proved<'p> {
    pub(crate) f: &'p thir::FnDef,
    /// The checks that the encoder reached.
    pub(crate) visited: FxHashSet<Check>,
    pub(crate) obligations: Vec<(Kind, Option<Check>, bool)>,
}

impl<'p> Proved<'p> {
    pub(crate) fn new<'o>(
        f: &'p thir::FnDef,
        visited: FxHashSet<Check>,
        found: impl Iterator<Item = (&'o Obligation, &'o Outcome)>,
    ) -> Self {
        Self {
            f,
            visited,
            obligations: found
                .map(|(o, outcome)| (o.kind, o.check, *outcome == Outcome::Proved))
                .collect(),
        }
    }

    /// Whether another proof may read the function as a definition: it ends,
    /// and it keeps the rules of verified modules (D-2351).
    pub(crate) fn defines(&self) -> bool {
        self.obligations
            .iter()
            .all(|(kind, _, proved)| *proved || !matches!(kind, Kind::Termination | Kind::Rule))
    }

    /// The words and numbers of what is proved of the function (D-2880).
    fn places(&self, program: &Program<'_>) -> Vec<(&'static str, u32)> {
        let Some(body) = self.f.body.as_ref() else {
            return Vec::new();
        };
        // Every obligation holds under a precondition that cannot (D-2671).
        if self
            .obligations
            .iter()
            .any(|(kind, _, proved)| *kind == Kind::Satisfiable && !proved)
        {
            return Vec::new();
        }
        let proved = |check: Check| {
            self.visited.contains(&check)
                && self
                    .obligations
                    .iter()
                    .all(|(_, of, proved)| *proved || *of != Some(check))
        };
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
        for (kind, _, proved) in &self.obligations {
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
                | Kind::Satisfiable => {}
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

/// The lines of `proved`, without those of a function that reads one of
/// `unsound` as a definition (D-2351).
pub(crate) fn lines(
    program: &Program<'_>,
    plan: &VerifyPlan,
    hasher: &mut Hasher<'_>,
    proved: &[Proved<'_>],
    unsound: &BTreeSet<DefId>,
) -> Result<Lines, Error> {
    let mut out = Lines::new();
    for p in proved {
        let places = p.places(program);
        if places.is_empty()
            || definitions(program, plan, hasher, p)?
                .iter()
                .any(|def| unsound.contains(def))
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
pub(crate) fn change(root: &Path, plan: &VerifyPlan, new: Lines) -> std::io::Result<Change> {
    let before = proofs::read(root)?;
    let old = proofs::parse(before.as_deref().unwrap_or_default());
    let mut lines = new;
    for (place, hash) in &old.lines {
        if plan.verified.contains(&place.module) && !plan.modules.contains(&place.module) {
            lines.insert(place.clone(), hash.clone());
        }
    }
    let mut differences = Vec::new();
    let places: BTreeSet<&Place> = old.lines.keys().chain(lines.keys()).collect();
    for place in places {
        match (old.lines.get(place), lines.get(place)) {
            (Some(_), None) => differences.push(format!("`{place}` is not proved")),
            (None, Some(_)) => differences.push(format!("`{place}` is proved and has no line")),
            (Some(a), Some(b)) if a != b => {
                differences.push(format!("`{place}` was proved for other code"));
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
    }
    for at in &old.malformed {
        differences.push(format!("line {} is not a proof", at.saturating_add(1)));
    }
    Ok(Change {
        before,
        after: proofs::format(&lines),
        differences,
    })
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
